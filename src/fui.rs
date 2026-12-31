//! The layer's own interface, in the style of a racing game's: slanted see-through boxes and condensed
//! text (Fira Sans Condensed, SIL Open Font License 1.1, `fui/FONT-OFL.txt`) drawn with premultiplied alpha
//! over the presented frame, after the driving gauge and before the layer's panels. The vehicle menu gives
//! it [`Layer`]s; it draws every frame what they last gave.
//!
//! Coordinates are in units of a 1080-line picture (scaled to the output's height), from an anchor point
//! given as a share of the output's width and height.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

mod metrics {
    include!("fui/metrics.rs");
}
use metrics::{ATLAS_H, ATLAS_W, EM, GLYPHS, Glyph};

const VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fui_vs.dxil"));
const PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fui_ps.dxil"));
const ATLAS_PACKED: &[u8] = include_bytes!("fui/atlas.lz4");
const CONSTANTS: u32 = 8;
/// An item's bytes in the list the shader reads (24 floats).
const ITEM: u64 = 96;
/// The lists: one a (allocator, list) pair of the overlay's, each this many items at most. A pair is handed
/// a frame again only once its fence has completed, so a list is never written while the GPU may read it.
pub(crate) const TURNS: usize = 16;
const MOST: u64 = 4096;

/// A typeface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// Upright semibold: the menus' text.
    Text,
    /// Extra bold italic: titles and numbers.
    Title,
    /// Condensed oblique: the speedometer's HUD digits and letters (Archivo Italic, with the 1 and
    /// 4 from Noto Sans Italic).
    Hud,
    /// Upright bold: the analogue speedometer's assist badges (Archivo Bold).
    Assist,
    /// Bolder condensed oblique: the digital speedometer's assist labels (Archivo Italic).
    AssistItalic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Centre,
    Right,
}

/// A thing drawn. Colours are straight (not premultiplied) RGBA, 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    /// A box (x, y its top left), its top `slant` units right of its bottom, its colour running from `top`
    /// to `bottom`.
    Box { x: f32, y: f32, w: f32, h: f32, slant: f32, top: [f32; 4], bottom: [f32; 4] },
    /// A line segment of constant width from (x0, y0) to (x1, y1): a rotated rectangle with rounded
    /// corners (`round` is the corner radius in units; half the width gives round caps and joins).
    Line { x0: f32, y0: f32, x1: f32, y1: f32, width: f32, colour: [f32; 4], round: f32 },
    /// Text standing on the baseline at y, `size` units to the em, aligned on x.
    Text { x: f32, y: f32, size: f32, face: Face, align: Align, colour: [f32; 4], text: String },
    /// Text as [`Item::Text`], squeezed horizontally by `squeeze` (the HUD's tall condensed digits).
    TextFit { x: f32, y: f32, size: f32, face: Face, align: Align, colour: [f32; 4], text: String, squeeze: f32 },
    /// Text as [`Item::TextFit`], rotated by `angle` degrees clockwise around its centre.
    TextRot { x: f32, y: f32, size: f32, face: Face, align: Align, colour: [f32; 4], text: String, squeeze: f32, angle: f32 },
    /// The analogue tachometer material (segmented ring, notches, redline arc, radial shade) over a square box.
    AnalogGauge { x: f32, y: f32, size: f32, redline: f32, dash: f32, opacity: f32 },
    /// The analogue needle material over a square box centred on the dial; `angle` radians clockwise.
    AnalogNeedle { x: f32, y: f32, size: f32, angle: f32, blur: f32, opacity: f32 },
    /// The digital RPM rail material over a 302x24 box; `current` and `redline` are 0..1 shares.
    DigitalGauge { x: f32, y: f32, w: f32, h: f32, current: f32, redline: f32, opacity: f32 },
    /// An anti-aliased ring with an optional soft glow over a square box; radii are 0..1 of half the box.
    Ring { x: f32, y: f32, size: f32, inner: f32, outer: f32, glow: f32, strength: f32, colour: [f32; 4], glow_colour: [f32; 4] },
    /// An anti-aliased annular sector over a square box (centre at the box centre); radii are 0..1 of
    /// half the box, angles in degrees clockwise from the +x axis. `border` > 0 draws an outline of
    /// that thickness (units) instead of a fill.
    Wedge { x: f32, y: f32, size: f32, inner: f32, outer: f32, a0: f32, a1: f32, top: [f32; 4], bottom: [f32; 4], border: f32 },
}

/// What a client shows: items around an anchor point (shares of the output's width and height), their
/// units times `scale` (1: a 1080-line picture's pixels), moved by `offset` (1080-line units, not
/// scaled by `scale`).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub anchor: [f32; 2],
    pub scale: f32,
    pub offset: [f32; 2],
    pub items: Vec<Item>,
}

/// The places a layer is kept, drawn in this order: the driving HUD under the menu, a question over it,
/// and the scene-debug readout on top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Hud = 0,
    Menu = 1,
    Prompt = 2,
    #[cfg(feature = "debug")]
    Debug = 3,
}

/// How many [`Slot`]s there are.
const SLOTS: usize = 4;

static LAYERS: [Mutex<Option<Layer>>; SLOTS] = [const { Mutex::new(None) }; SLOTS];
static SHOWN: [AtomicBool; SLOTS] = [const { AtomicBool::new(false) }; SLOTS];
/// What each layer holds, counted up by [`show`]/[`hide`]: the drawn items are laid out again only when
/// one of these moved (a frame otherwise re-uses the last layout: the menu's own is not small).
static VERSIONS: [AtomicU64; SLOTS] = [const { AtomicU64::new(0) }; SLOTS];

/// Shows `layer` in `slot` from the next present on.
pub fn show(slot: Slot, layer: Layer) {
    *LAYERS[slot as usize].lock().unwrap_or_else(|e| e.into_inner()) = Some(layer);
    SHOWN[slot as usize].store(true, Ordering::Release);
    VERSIONS[slot as usize].fetch_add(1, Ordering::AcqRel);
}

/// Shows nothing in `slot`.
pub fn hide(slot: Slot) {
    SHOWN[slot as usize].store(false, Ordering::Release);
    *LAYERS[slot as usize].lock().unwrap_or_else(|e| e.into_inner()) = None;
    VERSIONS[slot as usize].fetch_add(1, Ordering::AcqRel);
}

/// Leaves the HUD out of the next recorded frame only, keeping its layer: used when the game's own
/// UI had to be moved for that frame and would otherwise overlap the gauge for this one frame.
static HOLD_HUD: AtomicBool = AtomicBool::new(false);

pub fn hold_hud() {
    HOLD_HUD.store(true, Ordering::Release);
    #[cfg(feature = "debug")]
    tracing::info!("interface: hold_hud requested");
}

pub(crate) fn shown() -> bool {
    SHOWN.iter().any(|s| s.load(Ordering::Acquire))
}

/// Scales a layer's whole alpha by `a` (1: unchanged): every colour's alpha and the gauge materials'
/// own opacity. Lets the speedometer fade out as one piece without rebuilding its items.
pub fn fade(layer: &mut Layer, a: f32) {
    let a = a.clamp(0.0, 1.0);
    let dim = |c: &mut [f32; 4]| c[3] *= a;
    for item in &mut layer.items {
        match item {
            Item::Box { top, bottom, .. } => {
                dim(top);
                dim(bottom);
            }
            Item::Text { colour, .. } | Item::TextFit { colour, .. } | Item::TextRot { colour, .. } | Item::Line { colour, .. } => dim(colour),
            Item::Ring { colour, glow_colour, .. } => {
                dim(colour);
                dim(glow_colour);
            }
            Item::Wedge { top, bottom, .. } => {
                dim(top);
                dim(bottom);
            }
            Item::AnalogGauge { opacity, .. }
            | Item::AnalogNeedle { opacity, .. }
            | Item::DigitalGauge { opacity, .. } => *opacity *= a,
        }
    }
}

/// The glyph for `c` in `face`, or `?`'s when the face has none for it.
fn glyph(face: Face, c: char) -> Glyph {
    let table = GLYPHS[face as usize];
    match table.binary_search_by_key(&(c as u32), |g| g.code) {
        Ok(i) => table[i],
        Err(_) => table[table.binary_search_by_key(&('?' as u32), |g| g.code).unwrap_or(0)],
    }
}

/// How wide `text` is, in units, at `size` units to the em.
pub fn measure(face: Face, size: f32, text: &str) -> f32 {
    text.chars().map(|c| glyph(face, c).advance).sum::<f32>() * size / EM[face as usize]
}

/// The items as the shader takes them, in target pixels.
fn items(layer: &Layer, size: [u32; 2], out: &mut Vec<[f32; 24]>) {
    let k0 = size[1] as f32 / 1080.0;
    let k = k0 * layer.scale;
    let (ax, ay) = (
        layer.anchor[0] * size[0] as f32 + layer.offset[0] * k0,
        layer.anchor[1] * size[1] as f32 + layer.offset[1] * k0,
    );
    for item in &layer.items {
        match item {
            Item::Box { x, y, w, h, slant, top, bottom } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, w * k, h * k]);
                v[8..12].copy_from_slice(top);
                v[12..16].copy_from_slice(bottom);
                v[16] = slant * k;
                out.push(v);
            }
            Item::Line { x0, y0, x1, y1, width, colour, round } => {
                let (p0x, p0y) = (ax + x0 * k, ay + y0 * k);
                let (p1x, p1y) = (ax + x1 * k, ay + y1 * k);
                let hw = (width * k * 0.5).max(0.0);
                let (x_min, x_max) = (p0x.min(p1x) - hw, p0x.max(p1x) + hw);
                let (y_min, y_max) = (p0y.min(p1y) - hw, p0y.max(p1y) + hw);
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[x_min, y_min, x_max - x_min, y_max - y_min]);
                v[6] = -6.0;
                v[8..12].copy_from_slice(colour);
                v[12..16].copy_from_slice(colour);
                v[16] = hw;
                v[18] = round * k;
                v[20..24].copy_from_slice(&[p0x, p0y, p1x, p1y]);
                out.push(v);
            }
            Item::Text { x, y, size: em, face, align, colour, text } => {
                let scale = em * k / EM[*face as usize];
                let width = measure(*face, *em, text) * k;
                let mut pen = ax + x * k - match align {
                    Align::Left => 0.0,
                    Align::Centre => width / 2.0,
                    Align::Right => width,
                };
                let base = ay + y * k;
                for c in text.chars() {
                    let g = glyph(*face, c);
                    let [gx, gy, gw, gh] = g.cell;
                    let [left, top] = g.offset;
                    if gw > 0 {
                        let mut v = [0f32; 24];
                        v[..4].copy_from_slice(&[
                            pen + left * scale,
                            base + top * scale,
                            f32::from(gw) * scale,
                            f32::from(gh) * scale,
                        ]);
                        v[4..8].copy_from_slice(&[f32::from(gx), f32::from(gy), f32::from(gw), f32::from(gh)]);
                        v[8..12].copy_from_slice(colour);
                        v[12..16].copy_from_slice(colour);
                        out.push(v);
                    }
                    pen += g.advance * scale;
                }
            }
            Item::TextFit { x, y, size: em, face, align, colour, text, squeeze } => {
                let scale = em * k / EM[*face as usize];
                let sx = scale * squeeze.max(0.05);
                let width = measure(*face, *em, text) * k * squeeze.max(0.05);
                let mut pen = ax + x * k - match align {
                    Align::Left => 0.0,
                    Align::Centre => width / 2.0,
                    Align::Right => width,
                };
                let base = ay + y * k;
                for c in text.chars() {
                    let g = glyph(*face, c);
                    let [gx, gy, gw, gh] = g.cell;
                    let [left, top] = g.offset;
                    if gw > 0 {
                        let mut v = [0f32; 24];
                        v[..4].copy_from_slice(&[
                            pen + left * sx,
                            base + top * scale,
                            f32::from(gw) * sx,
                            f32::from(gh) * scale,
                        ]);
                        v[4..8].copy_from_slice(&[f32::from(gx), f32::from(gy), f32::from(gw), f32::from(gh)]);
                        v[8..12].copy_from_slice(colour);
                        v[12..16].copy_from_slice(colour);
                        out.push(v);
                    }
                    pen += g.advance * sx;
                }
            }
            Item::TextRot { x, y, size: em, face, align, colour, text, squeeze, angle } => {
                let scale = em * k / EM[*face as usize];
                let sx = scale * squeeze.max(0.05);
                let width = measure(*face, *em, text) * k * squeeze.max(0.05);
                let mut pen = ax + x * k - match align {
                    Align::Left => 0.0,
                    Align::Centre => width / 2.0,
                    Align::Right => width,
                };
                let base = ay + y * k;
                let pivot = match align {
                    Align::Left => ax + x * k + width / 2.0,
                    Align::Centre => ax + x * k,
                    Align::Right => ax + x * k - width / 2.0,
                };
                let pivot_y = base - 0.36 * em * k;
                let angle = angle.to_radians();
                for c in text.chars() {
                    let g = glyph(*face, c);
                    let [gx, gy, gw, gh] = g.cell;
                    let [left, top] = g.offset;
                    if gw > 0 {
                        let mut v = [0f32; 24];
                        v[..4].copy_from_slice(&[
                            pen + left * sx,
                            base + top * scale,
                            f32::from(gw) * sx,
                            f32::from(gh) * scale,
                        ]);
                        v[4..8].copy_from_slice(&[f32::from(gx), f32::from(gy), f32::from(gw), f32::from(gh)]);
                        v[8..12].copy_from_slice(colour);
                        v[12..16].copy_from_slice(colour);
                        v[17] = angle;
                        v[20] = pivot;
                        v[21] = pivot_y;
                        out.push(v);
                    }
                    pen += g.advance * sx;
                }
            }
            Item::AnalogGauge { x, y, size: s, redline, dash, opacity } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, s * k, s * k]);
                v[6] = -1.0;
                v[8..12].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[12..16].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[20..24].copy_from_slice(&[*redline, *dash, *opacity, 0.0]);
                out.push(v);
            }
            Item::AnalogNeedle { x, y, size: s, angle, blur, opacity } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, s * k, s * k]);
                v[6] = -2.0;
                v[8..12].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[12..16].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[20..24].copy_from_slice(&[*angle, *blur, *opacity, 0.0]);
                out.push(v);
            }
            Item::DigitalGauge { x, y, w, h, current, redline, opacity } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, w * k, h * k]);
                v[6] = -3.0;
                v[8..12].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[12..16].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
                v[20..24].copy_from_slice(&[*current, *redline, *opacity, 0.0]);
                out.push(v);
            }
            Item::Wedge { x, y, size: s, inner, outer, a0, a1, top, bottom, border } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, s * k, s * k]);
                v[6] = -5.0;
                v[8..12].copy_from_slice(top);
                v[12..16].copy_from_slice(bottom);
                v[16] = border * k;
                v[20..24].copy_from_slice(&[*inner, *outer, a0.to_radians(), a1.to_radians()]);
                out.push(v);
            }
            Item::Ring { x, y, size: s, inner, outer, glow, strength, colour, glow_colour } => {
                let mut v = [0f32; 24];
                v[..4].copy_from_slice(&[ax + x * k, ay + y * k, s * k, s * k]);
                v[6] = -4.0;
                v[8..12].copy_from_slice(colour);
                v[12..16].copy_from_slice(glow_colour);
                v[20..24].copy_from_slice(&[*inner, *outer, *glow, *strength]);
                out.push(v);
            }
        }
    }
}

struct Pass {
    root: ID3D12RootSignature,
    atlas: ID3D12Resource,
    ring: ID3D12Resource,
    mapped: usize,
    made: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
}

// SAFETY: D3D12 objects are free-threaded; the mapping is written by one present at a time.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// The pass for `device`, made on first use. It belongs to the device that made it (root signature, pipeline
/// states and resources are the device's own), so a device the layer makes anew gets a pass of its own
/// instead of objects of a device that may be gone.
/// Makes the interface's pass (atlas upload, root signature) and the pipeline for `format` now, so the
/// first layer shown does not pay for them on a game frame.
pub(crate) fn warm(device: &ID3D12Device, format: DXGI_FORMAT) {
    let at = std::time::Instant::now();
    if let Some(pass) = pass(device) {
        let _ = pass.pipeline(device, format);
    }
    tracing::info!(ms = at.elapsed().as_millis() as u64, "interface: warmed");
}

fn pass(device: &ID3D12Device) -> Option<Arc<Pass>> {
    static PASS: Mutex<Option<(usize, Option<Arc<Pass>>)>> = Mutex::new(None);
    let at = device.as_raw() as usize;
    let mut slot = PASS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((made_for, pass)) = slot.as_ref()
        && *made_for == at
    {
        return pass.clone();
    }
    let made = if VS.is_empty() || PS.is_empty() {
        tracing::warn!("interface: its shaders were not compiled (no dxc at build); not drawn");
        None
    } else {
        match Pass::new(device) {
            Ok(p) => Some(Arc::new(p)),
            Err(e) => {
                tracing::error!(error = %e, "interface: could not be made; not drawn");
                None
            }
        }
    };
    *slot = Some((at, made.clone()));
    made
}

/// The atlas, unpacked from its LZ4 block (see `make_atlas.py`).
fn unpack_atlas() -> Option<Vec<u8>> {
    let want = ATLAS_W as usize * ATLAS_H as usize;
    let src = ATLAS_PACKED;
    let mut out = Vec::with_capacity(want);
    let mut i = 0usize;
    while i < src.len() {
        let token = src[i];
        i += 1;
        let mut lit = (token >> 4) as usize;
        if lit == 15 {
            loop {
                let b = *src.get(i)?;
                i += 1;
                lit += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        if i + lit > src.len() || out.len() + lit > want {
            return None;
        }
        out.extend_from_slice(&src[i..i + lit]);
        i += lit;
        if i >= src.len() {
            break;
        }
        let off = u16::from_le_bytes([*src.get(i)?, *src.get(i + 1)?]) as usize;
        i += 2;
        if off == 0 || off > out.len() {
            return None;
        }
        let mut mlen = (token & 0x0f) as usize;
        if mlen == 15 {
            loop {
                let b = *src.get(i)?;
                i += 1;
                mlen += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        mlen += 4;
        if out.len() + mlen > want {
            return None;
        }
        let start = out.len() - off;
        for k in 0..mlen {
            let b = out[start + k];
            out.push(b);
        }
    }
    (out.len() == want).then_some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_packed_atlas_unpacks_to_its_size() {
        let raw = super::unpack_atlas().expect("atlas");
        assert_eq!(raw.len(), super::ATLAS_W as usize * super::ATLAS_H as usize);
        assert!(raw.iter().any(|&b| b != 0));
    }

    #[test]
    fn fading_scales_every_colour_and_the_gauge_opacity() {
        let mut layer = super::Layer {
            anchor: [1.0, 1.0],
            scale: 1.0,
            offset: [0.0, 0.0],
            items: vec![
                super::Item::Box {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                    slant: 0.0,
                    top: [1.0, 1.0, 1.0, 0.8],
                    bottom: [1.0, 1.0, 1.0, 0.4],
                },
                super::Item::TextFit {
                    x: 0.0,
                    y: 0.0,
                    size: 10.0,
                    face: super::Face::Hud,
                    align: super::Align::Left,
                    colour: [1.0, 1.0, 1.0, 1.0],
                    text: "7".to_owned(),
                    squeeze: 1.0,
                },
                super::Item::AnalogGauge { x: 0.0, y: 0.0, size: 10.0, redline: 0.5, dash: 0.1, opacity: 1.0 },
            ],
        };
        super::fade(&mut layer, 0.5);
        match &layer.items[0] {
            super::Item::Box { top, bottom, .. } => {
                assert_eq!(top[3], 0.4);
                assert_eq!(bottom[3], 0.2);
            }
            _ => panic!("expected a box"),
        }
        match &layer.items[1] {
            super::Item::TextFit { colour, .. } => assert_eq!(colour[3], 0.5),
            _ => panic!("expected text"),
        }
        match &layer.items[2] {
            super::Item::AnalogGauge { opacity, .. } => assert_eq!(*opacity, 0.5),
            _ => panic!("expected a gauge"),
        }
    }
}

fn upload(device: &ID3D12Device, size: u64) -> windows::core::Result<ID3D12Resource> {
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: descriptions of live data through the call.
    unsafe {
        device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut made,
        )?;
    }
    made.ok_or_else(windows::core::Error::empty)
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let srv = |register: u32| D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            srv(0),
            srv(1),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: CONSTANTS },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 0,
            pStaticSamplers: std::ptr::null(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: descriptions of live data through each call; the copies stay inside the mappings.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let raw = unpack_atlas().ok_or_else(windows::core::Error::empty)?;
            let atlas = upload(device, raw.len().next_multiple_of(4) as u64)?;
            let mut at = std::ptr::null_mut();
            atlas.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut at))?;
            std::ptr::copy_nonoverlapping(raw.as_ptr(), at.cast::<u8>(), raw.len());
            atlas.Unmap(0, None);
            let ring = upload(device, TURNS as u64 * MOST * ITEM)?;
            let mut mapped = std::ptr::null_mut();
            ring.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut mapped))?;
            Ok(Pass { root, atlas, ring, mapped: mapped as usize, made: Mutex::default() })
        }
    }

    fn pipeline(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, p)) = made.iter().find(|m| m.0 == format.0) {
            return p.clone();
        }
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        let mut blending = D3D12_BLEND_DESC::default();
        let t = &mut blending.RenderTarget[0];
        t.BlendEnable = true.into();
        t.SrcBlend = D3D12_BLEND_ONE;
        t.DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
        t.BlendOp = D3D12_BLEND_OP_ADD;
        t.SrcBlendAlpha = D3D12_BLEND_ONE;
        t.DestBlendAlpha = D3D12_BLEND_INV_SRC_ALPHA;
        t.BlendOpAlpha = D3D12_BLEND_OP_ADD;
        t.RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
        let mut targets = [DXGI_FORMAT_UNKNOWN; 8];
        targets[0] = format;
        // SAFETY: the description points at live data through the call.
        let made_now = unsafe {
            device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                VS: code(VS),
                PS: code(PS),
                BlendState: blending,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: targets,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            })
        };
        let pipeline = match made_now {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::error!(error = %e, format = format.0, "interface: no pipeline for this back buffer; not drawn");
                None
            }
        };
        made.push((format.0, pipeline.clone()));
        pipeline
    }
}

#[repr(C)]
struct Constants {
    target: [f32; 2],
    hdr: f32,
    white: f32,
    atlas_w: u32,
    atlas_h: u32,
    pad: [f32; 2],
}

/// What the interface's white is worth on an HDR target (SDR reference white in nits).
const HDR_WHITE_NITS: f32 = 203.0;

/// The output the interface was last drawn on (zero until the first present).
static OUTPUT: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// The output size of the last presented frame, for layers that place themselves on it.
pub fn output_size() -> Option<[u32; 2]> {
    let size = [OUTPUT[0].load(Ordering::Relaxed), OUTPUT[1].load(Ordering::Relaxed)];
    (size[0] > 0 && size[1] > 0).then_some(size)
}

/// Records the interface's draw into `list` over the render target `rtv` (of `size` and `format`, in the
/// render target state). `turn` is the list's own place in the ring (its pair's index). Sets the list's root
/// signature, pipeline, target, viewport, scissor and topology and puts none of them back.
pub(crate) fn record(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    rtv: windows::Win32::Graphics::Direct3D12::D3D12_CPU_DESCRIPTOR_HANDLE,
    size: [u32; 2],
    format: DXGI_FORMAT,
    turn: usize,
) {
    OUTPUT[0].store(size[0], Ordering::Relaxed);
    OUTPUT[1].store(size[1], Ordering::Relaxed);
    struct Cache {
        versions: [u64; SLOTS],
        size: [u32; 2],
        /// The layout the items below are, counted up whenever they are laid out again.
        layout: u64,
        /// Per turn: the layout its list already holds. A frame that changes nothing writes nothing into
        /// the ring (the turn's list still holds the same items: its pair last read them with this layout).
        uploaded: [u64; TURNS],
        /// The ring the turns above belong to (a pass of a device made anew starts a new one).
        ring: usize,
        /// Whether the last layout left the HUD out (see [`hold_hud`]).
        held: bool,
        all: Vec<[f32; 24]>,
    }
    static CACHE: Mutex<Cache> = Mutex::new(Cache {
        versions: [u64::MAX; SLOTS],
        size: [0; 2],
        layout: 0,
        uploaded: [u64::MAX; TURNS],
        ring: 0,
        held: false,
        all: Vec::new(),
    });
    let turn = turn % TURNS;
    // The menu does not change between inputs: lay it out again only when it did (or the target did).
    let versions = [
        VERSIONS[0].load(Ordering::Acquire),
        VERSIONS[1].load(Ordering::Acquire),
        VERSIONS[2].load(Ordering::Acquire),
        VERSIONS[3].load(Ordering::Acquire),
    ];
    let hold = HOLD_HUD.swap(false, Ordering::AcqRel);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.versions != versions || cache.size != size || cache.held != hold {
        #[cfg(feature = "debug")]
        let slots_shown: Vec<bool> = SHOWN.iter().map(|s| s.load(Ordering::Acquire)).collect();
        cache.all.clear();
        for (slot, layer) in LAYERS.iter().enumerate() {
            if !SHOWN[slot].load(Ordering::Acquire) || (hold && slot == Slot::Hud as usize) {
                continue;
            }
            if let Some(layer) = layer.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                items(layer, size, &mut cache.all);
            }
        }
        cache.all.truncate(MOST as usize);
        cache.versions = versions;
        cache.size = size;
        cache.held = hold;
        cache.layout = cache.layout.wrapping_add(1);
        #[cfg(feature = "debug")]
        if hold {
            tracing::info!(
                slots_shown = ?slots_shown,
                items = cache.all.len(),
                versions = ?versions,
                "interface: HUD layer held out of this frame"
            );
        }
    }
    let count = cache.all.len();
    if count == 0 {
        return;
    }
    let Some(pass) = pass(device) else { return };
    let Some(pipeline) = pass.pipeline(device, format) else { return };
    if cache.ring != pass.mapped {
        cache.uploaded = [u64::MAX; TURNS];
        cache.ring = pass.mapped;
    }
    let offset = turn as u64 * MOST * ITEM;
    if cache.uploaded[turn] != cache.layout {
        // SAFETY: inside the ring's mapping (MOST items a turn); the pair this turn belongs to last read
        // it in a frame whose fence has completed (the overlay hands a pair out only then).
        unsafe {
            std::ptr::copy_nonoverlapping(cache.all.as_ptr().cast::<u8>(), (pass.mapped as *mut u8).add(offset as usize), count * ITEM as usize);
        }
        cache.uploaded[turn] = cache.layout;
    }
    drop(cache);
    // An HDR10 target holds ST 2084 codes: write through the PQ curve.
    let white = (format == DXGI_FORMAT_R10G10B10A2_UNORM).then_some(HDR_WHITE_NITS);
    let constants = Constants {
        target: [size[0] as f32, size[1] as f32],
        hdr: if white.is_some() { 1.0 } else { 0.0 },
        white: white.unwrap_or(0.0),
        atlas_w: ATLAS_W,
        atlas_h: ATLAS_H,
        pad: [0.0; 2],
    };
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(items = count, format = format.0, hdr = white.is_some(), "interface: drawn");
    }
    // SAFETY: an open list; the pass's own objects are held here for the call and belong to this device;
    // the back buffer is a render target in that state (the caller's).
    unsafe {
        let target = rtv;
        list.SetGraphicsRootSignature(&pass.root);
        list.SetPipelineState(&pipeline);
        list.SetGraphicsRootShaderResourceView(0, pass.ring.GetGPUVirtualAddress() + offset);
        list.SetGraphicsRootShaderResourceView(1, pass.atlas.GetGPUVirtualAddress());
        list.SetGraphicsRoot32BitConstants(2, CONSTANTS, (&raw const constants).cast(), 0);
        list.OMSetRenderTargets(1, Some(&target), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: size[0] as f32, Height: size[1] as f32, MinDepth: 0.0, MaxDepth: 1.0 }]);
        list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: size[0] as i32, bottom: size[1] as i32 }]);
        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        list.DrawInstanced(6, count as u32, 0, 0);
    }
}
