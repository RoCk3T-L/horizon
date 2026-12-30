//! Probes the game's HUD Scaleform movies (AS3) to find the bottom-right corner layout.
//!
//! The game's HUD is Scaleform: each movie component in the draw list owns a movie view whose
//! ActionScript root exposes variables and functions (`root.getChildAt`, `root.stage.stageWidth`,
//! ...). This module calls into the "hud" movies while the speedometer is shown and logs the
//! display tree so the bottom-right container can be located and lifted.

use std::ffi::CString;
#[cfg(feature = "debug")]
use std::sync::atomic::AtomicU32;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once};
use std::time::Duration;

use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const UI_SCENE_MGR_RVA: u64 = 0x0999_ABA0;
const MGR_LOCK: u64 = 0x1420;
const LOCK_ENTER_RVA: u64 = 0x0000_4B40;
const LOCK_LEAVE_RVA: u64 = 0x04D9_DAB0;
const MOVIE_COMPONENT_VIEW: u64 = 120;
const MOVIE_VIEW_STATE: u64 = 208;
const MOVIE_VIEW_STATE_READY: u32 = 1;
const MOVIE_VIEW_MOVIE: u64 = 192;
const MOVIE_ROOT: u64 = 24;
const AS3_ROOT_VTABLE_RVA: u64 = 0x0663_E450;
const VT_SET_VARIABLE: u64 = 392;
const VT_GET_VARIABLE: u64 = 400;
#[cfg(feature = "debug")]
const VT_INVOKE: u64 = 456;
const GFX_VALUE_RELEASE_RVA: u64 = 0x00EA_EC00;

const VALUE_UNDEFINED: u32 = 0;
const VALUE_NULL: u32 = 1;
const VALUE_BOOL: u32 = 2;
const VALUE_INT: u32 = 3;
const VALUE_UINT: u32 = 4;
const VALUE_NUMBER: u32 = 5;
const VALUE_STRING: u32 = 6;
const VALUE_MANAGED: u32 = 0x40;
const VALUE_TYPE_MASK: u32 = 0x3F;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Value {
    managed: [u64; 2],
    object: u64,
    kind: u32,
    _pad: u32,
    data: u64,
    _pad2: u64,
}

impl Value {
    fn empty() -> Self {
        Value {
            managed: [u64::MAX; 2],
            object: 0,
            kind: VALUE_UNDEFINED,
            _pad: 0,
            data: 0,
            _pad2: 0,
        }
    }
}

#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "debug"), allow(dead_code))]
enum Out {
    Undefined,
    Null,
    Bool(bool),
    Int(i32),
    UInt(u32),
    Num(f64),
    Str(String),
    Other(u32),
}

#[cfg(feature = "debug")]
impl Out {
    fn text(&self) -> String {
        match self {
            Out::Undefined => "undefined".to_owned(),
            Out::Null => "null".to_owned(),
            Out::Bool(b) => b.to_string(),
            Out::Int(i) => i.to_string(),
            Out::UInt(u) => u.to_string(),
            Out::Num(n) => format!("{n:.3}"),
            Out::Str(s) => format!("{s:?}"),
            Out::Other(k) => format!("other({k})"),
        }
    }
}

#[cfg(feature = "debug")]
static PROBE_KEY_DOWN: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "debug")]
static DUMPS: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "debug")]
static STATE: Mutex<()> = Mutex::new(());
#[cfg(feature = "debug")]
static LAST_CMD: Mutex<Option<String>> = Mutex::new(None);

/// The bottom-right shift currently applied to the game's own UI, in 3840x2160 pixels.
static RESERVE_SHIFT: AtomicI32 = AtomicI32::new(0);
static RESERVE_PROMPT_ROOT: AtomicU64 = AtomicU64::new(0);
static RESERVE_INTERACT_ROOT: AtomicU64 = AtomicU64::new(0);
static RESERVE_ROOTS_AT: AtomicI64 = AtomicI64::new(0);
/// Test override for the shift in 3840x2160 pixels (0 = follow the speedometer).
#[cfg(feature = "debug")]
static RESERVE_FORCE: AtomicI32 = AtomicI32::new(0);
/// Set when the game's own UI had to be moved on a frame the gauge could overlap it: the HUD is
/// left out of that frame so a newly appearing UI never shows at the gauge's place.
static HOLD_HUD: AtomicBool = AtomicBool::new(false);
/// Every layout container ever lifted, so only newly appearing ones hold the HUD back.
static SEEN_ANCHORS: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// A layout node (an fwui viewbox) anchored to the bottom-right corner of the screen. The layout
/// engine places it at `parentBottom - height - marginBottom` (its `f30[3]`), so lifting the whole
/// bottom-right block above the gauge is one value on the layout input: the engine re-lays the
/// block out by itself (content changes, reflows, new panels) and the AS3 values follow.
struct LayoutAnchor {
    node: u64,
    /// The AS3 instance name the node is mirrored under: its address as 16 hex digits.
    name: String,
    /// The bottom margin the game ships with, put back when the gauge hides.
    base_margin: f32,
    /// The bottom margin last written by this module (to tell the game's own layout writes apart).
    last_margin: f32,
    /// The movie root the node's AS3 instance lives under (for the immediate pre-layout write).
    gfx_root: u64,
    /// Layout pixels per AS3 coordinate unit (the AS3 y is the node's position in movie units).
    as3_scale: f32,
    /// The y last written through AS3 (NaN once the engine has laid the node out).
    last_as3: f32,
}

static ANCHORS: Mutex<Vec<LayoutAnchor>> = Mutex::new(Vec::new());
static ANCHORS_AT: AtomicI64 = AtomicI64::new(0);

const NODE_PARENT: u64 = 0x70;
const NODE_MARGINS: u64 = 0x30;
const NODE_KIDS: u64 = 0x16c;
const NODE_KID_ARRAY: u64 = 0x170;
const NODE_WORLD: u64 = 0x108;
const VT_MOVIEVIEW_RVA: u64 = 0x0619_F590;
const VT_VIEWBOX_RVA: u64 = 0x0631_2440;
/// The movie component's UI wrapper; the wrapper holds the fwui movie view at +0x10.
const COMPONENT_UI_VIEW: u64 = 0x30;

fn clock_ms() -> i64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// F9: scans the game's HUD movies on demand while the wanted UI is on screen.
#[cfg(feature = "debug")]
const PROBE_KEY: usize = 0x78;
#[cfg(feature = "debug")]
const CMD_PATH: &str = r"E:\Games\GTA6\GAME\vodka-win64\horizon_cmd.txt";
#[cfg(feature = "debug")]
const OUT_PATH: &str = r"E:\Games\GTA6\GAME\vodka-win64\horizon_out.txt";

/// Requests from the frame threads. All game-memory, Scaleform and game-lock work runs on the
/// reserve's own worker: waiting on the game's UI lock from the script tick or the present stalls
/// whole frames (hundreds of milliseconds while the game rebuilds its HUD on vehicle entry).
static TICK_PENDING: AtomicBool = AtomicBool::new(false);
static TICK_MS: AtomicI64 = AtomicI64::new(0);
static FRAME_PENDING: AtomicBool = AtomicBool::new(false);
/// Handshake for the present's frame request: the worker records which request finished and whether
/// that pass moved the game's UI, so the present can hold the HUD back on the same frame.
static FRAME_SEQ: AtomicU64 = AtomicU64::new(0);
static FRAME_REQ_SEQ: AtomicU64 = AtomicU64::new(0);
static FRAME_DONE_SEQ: AtomicU64 = AtomicU64::new(0);
static FRAME_MOVED_SEQ: AtomicU64 = AtomicU64::new(0);
static FRAME_WAIT: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
#[cfg(feature = "debug")]
static PROBE_PENDING: AtomicBool = AtomicBool::new(false);
static WAKE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());
/// Set until the worker has been spawned; if spawning fails, work runs on the caller's thread.
static WORKER_ABSENT: AtomicBool = AtomicBool::new(true);
static WORKER_STARTED: Once = Once::new();

fn wake() {
    let _guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
    WAKE.1.notify_one();
}

fn pending() -> bool {
    #[cfg(feature = "debug")]
    if PROBE_PENDING.load(Ordering::Acquire) {
        return true;
    }
    TICK_PENDING.load(Ordering::Acquire) || FRAME_PENDING.load(Ordering::Acquire)
}

fn ensure_worker() {
    WORKER_STARTED.call_once(|| {
        match std::thread::Builder::new()
            .name("horizon-ui-reserve".to_owned())
            .spawn(worker_loop)
        {
            Ok(_) => {
                WORKER_ABSENT.store(false, Ordering::Release);
                #[cfg(feature = "debug")]
                tracing::info!("horizon ui reserve: worker running");
            }
            Err(_e) => {
                #[cfg(feature = "debug")]
                tracing::warn!(error = %_e, "horizon ui reserve: no worker; running on the caller's thread");
            }
        }
    });
    if WORKER_ABSENT.load(Ordering::Acquire) {
        pump();
    }
}

fn worker_loop() {
    loop {
        let mut guard = WAKE.0.lock().unwrap_or_else(|e| e.into_inner());
        while !pending() {
            // The timeout only rechecks in case a wake was missed; requests wake us at once.
            let (next, _) = WAKE.1.wait_timeout(guard, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
        drop(guard);
        pump();
    }
}

/// Runs whatever the frame threads asked for, off their threads.
fn pump() {
    #[cfg(feature = "debug")]
    let at = std::time::Instant::now();
    #[cfg(feature = "debug")]
    if PROBE_PENDING.swap(false, Ordering::AcqRel) {
        let _guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let n = DUMPS.fetch_add(1, Ordering::AcqRel) + 1;
        tracing::info!(dump = n, "horizon ui reserve: as3 probe started");
        probe_movies();
        tracing::info!(dump = n, "horizon ui reserve: as3 probe finished");
    }
    // The present's request goes first: it is the one that has to answer this frame.
    let frame = FRAME_PENDING.swap(false, Ordering::AcqRel);
    if frame {
        let seq = FRAME_REQ_SEQ.load(Ordering::Acquire);
        let moved = apply_reserve(clock_ms(), false);
        if moved {
            FRAME_MOVED_SEQ.store(seq, Ordering::Release);
        }
        FRAME_DONE_SEQ.store(seq, Ordering::Release);
        let _guard = FRAME_WAIT.0.lock().unwrap_or_else(|e| e.into_inner());
        FRAME_WAIT.1.notify_all();
    }
    let tick = TICK_PENDING.swap(false, Ordering::AcqRel);
    if tick {
        #[cfg(feature = "debug")]
        commands();
        // The tick runs ahead of the frame threads: a hold queued from here would skip the HUD on a
        // later, already aligned frame (the gauge visibly blinks), so only the present's own
        // synchronous answer may hold the HUD back.
        apply_reserve(TICK_MS.load(Ordering::Acquire), true);
    }
    #[cfg(feature = "debug")]
    {
        let total = at.elapsed().as_micros() as u64;
        if total >= 5_000 {
            tracing::info!(
                total_ms = total as f64 / 1000.0,
                tick,
                frame,
                "horizon ui reserve: slow worker pass"
            );
        }
    }
}

/// The debug command channel, checked at the script tick's cadence on the worker.
#[cfg(feature = "debug")]
fn commands() {
    if let Ok(text) = std::fs::read_to_string(CMD_PATH) {
        let changed = {
            let mut last = LAST_CMD.lock().unwrap_or_else(|e| e.into_inner());
            if last.as_deref() == Some(text.as_str()) {
                false
            } else {
                *last = Some(text.clone());
                true
            }
        };
        if changed && !text.trim().is_empty() {
            let _guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
            let base = crate::bench_route::image_base();
            let out = run_commands(base, &text);
            let _ = std::fs::write(OUT_PATH, out);
        }
    }
}

/// Called from the script tick after the scene checks have run: publishes the request only.
pub fn tick(now_ms: i64) {
    #[cfg(feature = "debug")]
    {
        let down = crate::input::key_down(PROBE_KEY);
        let was = PROBE_KEY_DOWN.swap(down, Ordering::AcqRel);
        if down && !was {
            PROBE_PENDING.store(true, Ordering::Release);
        }
    }
    TICK_MS.store(now_ms, Ordering::Release);
    TICK_PENDING.store(true, Ordering::Release);
    wake();
    ensure_worker();
}

/// The shift the speedometer wants right now, in 3840x2160 pixels.
fn wanted_shift() -> i32 {
    #[cfg(feature = "debug")]
    {
        let force = RESERVE_FORCE.load(Ordering::Relaxed);
        if force != 0 {
            return force;
        }
    }
    (crate::speedo::reserve_top_px() * 2.0).round() as i32
}

/// Called once a frame from the swap chain's present, after the game built its frame: asks the
/// worker to apply the shift and waits a short moment for its answer, so the HUD can be held back
/// on the same frame when the game moved its own UI. A long UI-lock hold (the game rebuilding its
/// HUD) is not waited for: that would stall the present for hundreds of milliseconds.
pub fn apply_frame() -> bool {
    if crate::speedo::reserve_top_px() == 0.0 && RESERVE_SHIFT.load(Ordering::Relaxed) == 0 {
        return false;
    }
    ensure_worker();
    if WORKER_ABSENT.load(Ordering::Acquire) {
        return apply_reserve(clock_ms(), false);
    }
    let seq = FRAME_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    FRAME_REQ_SEQ.store(seq, Ordering::Release);
    FRAME_PENDING.store(true, Ordering::Release);
    wake();
    let deadline = std::time::Instant::now() + Duration::from_millis(1);
    let mut guard = FRAME_WAIT.0.lock().unwrap_or_else(|e| e.into_inner());
    while FRAME_DONE_SEQ.load(Ordering::Acquire) < seq {
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        let (next, _) = FRAME_WAIT.1.wait_timeout(guard, deadline - now).unwrap_or_else(|e| e.into_inner());
        guard = next;
    }
    drop(guard);
    let done = FRAME_DONE_SEQ.load(Ordering::Acquire) >= seq;
    let moved = done && FRAME_MOVED_SEQ.load(Ordering::Acquire) == seq;
    #[cfg(feature = "debug")]
    if moved {
        tracing::info!(seq, "horizon ui reserve: hold hud this frame");
    }
    #[cfg(feature = "debug")]
    if !done {
        tracing::info!(seq, "horizon ui reserve: frame pass timed out");
    }
    moved
}

/// Whether the HUD has to be left out of the frame about to be drawn (and clears the flag).
pub fn take_hold() -> bool {
    HOLD_HUD.swap(false, Ordering::AcqRel)
}

/// Moves the game's own bottom-right UI above the speedometer. The button-prompt strip's movie
/// and the interaction-prompt movie are lifted by their root. Every bottom-right layout container
/// is lifted through its bottom margin, so the game's own layout engine computes the shifted
/// positions and everything inside it (avatar, race panel, notifications, ...) follows; the same
/// position is also written to AS3 for the frames before that layout runs.
fn apply_reserve(now_ms: i64, discover: bool) -> bool {
    let want = wanted_shift();
    let applied = RESERVE_SHIFT.load(Ordering::Relaxed);
    if want == 0 && applied == 0 {
        return false;
    }
    let base = crate::bench_route::image_base();
    if base == 0 {
        return false;
    }
    let mgr = read_u64_local(base + UI_SCENE_MGR_RVA).unwrap_or(0);
    if mgr == 0 {
        return false;
    }
    let (prompt_root, interact_root, movies) = if discover {
        let (mgr2, movies) = resolve_movies(base);
        if mgr2 == 0 {
            return false;
        }
        let (prompt, interact) = reserve_roots(base, mgr, &movies, now_ms);
        (prompt, interact, movies)
    } else {
        (
            RESERVE_PROMPT_ROOT.load(Ordering::Relaxed),
            RESERVE_INTERACT_ROOT.load(Ordering::Relaxed),
            Vec::new(),
        )
    };
    #[cfg(not(feature = "debug"))]
    let _ = prompt_root;
    let valid = |r: u64| r != 0 && read_u64_local(r).unwrap_or(0) == base + AS3_ROOT_VTABLE_RVA;
    let shift_changed = want != applied;
    let mut moved = false;
    // The prompt strip's movie is lifted through its own bottom-right layout container instead of
    // root.y: the game only resets root.y when the prompt appears, so a container margin survives
    // and the prompt renders at the lifted place on its very first frame.
    for root in [interact_root] {
        if !valid(root) {
            continue;
        }
        let cur = f64::from(num_of(as3_get(base, mgr, root, "root.y")));
        let target = -(want as f64);
        if (cur - target).abs() > 0.5 {
            let visible = root_visible(base, mgr, root);
            #[cfg(feature = "debug")]
            let alpha = as3_get(base, mgr, root, "root.alpha").map(|o| o.text());
            let written = set_num(base, mgr, root, "root.y", target);
            // A genuinely reset root is one the game put back to 0 while the shift itself did not
            // change. Following a shift change (speedometer setting being adjusted) moves the root
            // ourselves and must not hold the gauge back on every such frame.
            let reset_by_game = cur.abs() <= 0.5;
            let hold = written && reset_by_game && !shift_changed && visible != Some(false);
            if hold {
                moved = true;
            }
            #[cfg(feature = "debug")]
            tracing::info!(
                root = format!("{root:#x}"),
                was = cur,
                target,
                written,
                hold,
                reset_by_game,
                visible = ?visible,
                alpha = ?alpha,
                "horizon ui reserve: interaction root y adjusted"
            );
        }
    }
    let mut anchors = ANCHORS.lock().unwrap_or_else(|e| e.into_inner());
    if discover
        && (anchors.is_empty() || now_ms.saturating_sub(ANCHORS_AT.load(Ordering::Relaxed)) > 2000)
    {
        ANCHORS_AT.store(now_ms, Ordering::Relaxed);
        refresh_anchors(base, mgr, &movies, interact_root, &mut anchors);
        #[cfg(feature = "debug")]
        {
            static LAST_LOG: Mutex<String> = Mutex::new(String::new());
            let names = format!(
                "{:?}",
                anchors
                    .iter()
                    .map(|a| (a.name.clone(), a.base_margin, a.as3_scale))
                    .collect::<Vec<_>>()
            );
            let mut last = LAST_LOG.lock().unwrap_or_else(|e| e.into_inner());
            if *last != names {
                *last = names.clone();
                tracing::info!(count = anchors.len(), nodes = %names, "horizon ui reserve: layout anchors");
            }
        }
        let mut seen = SEEN_ANCHORS.lock().unwrap_or_else(|e| e.into_inner());
        for a in anchors.iter() {
            if !seen.contains(&a.node) {
                seen.push(a.node);
                moved = true;
                #[cfg(feature = "debug")]
                tracing::info!(
                    node = format!("{:#x}", a.node),
                    scale = a.as3_scale,
                    "horizon ui reserve: hold hud while moving new layout container"
                );
            }
        }
    }
    anchors.retain(|a| read_u64_local(a.node).unwrap_or(0) == base + VT_VIEWBOX_RVA);
    for a in anchors.iter_mut() {
        let Some(parent) = read_u64_local(a.node + NODE_PARENT) else { continue };
        if parent == 0 {
            continue;
        }
        let ph = node_f32(parent, NODE_WORLD + 20);
        let py = node_f32(parent, NODE_WORLD + 28);
        let h = node_f32(a.node, NODE_WORLD + 20);
        // The game's own layout writes its margin back now and then (and slides the node in with
        // a negative margin while the HUD loads): that value is the base margin, never a negative
        // slide-in offset.
        let cur_margin = node_f32(a.node, NODE_MARGINS + 12);
        if (cur_margin - a.last_margin).abs() > 0.01 {
            let new_base = cur_margin.max(0.0);
            #[cfg(feature = "debug")]
            if (new_base - a.base_margin).abs() > 0.01 {
                tracing::info!(
                    node = format!("{:#x}", a.node),
                    old_base = a.base_margin,
                    new_base,
                    cur_margin,
                    last_margin = a.last_margin,
                    want,
                    "horizon ui reserve: anchor base margin adopted"
                );
            }
            a.base_margin = new_base;
        }
        let base_world = py + ph - h - a.base_margin;
        let target = base_world - want as f32;
        // The layout input: the bottom margin the engine places the node with.
        let margin = a.base_margin + want as f32;
        if (cur_margin - margin).abs() > 0.01 {
            write_f32(a.node + NODE_MARGINS + 12, margin);
        }
        a.last_margin = margin;
        // Until the engine lays the tree out again (it does every couple of seconds, and on every
        // content change), put the node at the shifted place through AS3 directly.
        let world = node_f32(a.node, NODE_WORLD + 28);
        if (world - target).abs() <= 1.0 {
            a.last_as3 = f32::NAN;
        } else if !((a.last_as3 - target).abs() < 0.01) && valid(a.gfx_root) {
            let path = format!("root.{}.y", a.name);
            let as3_target = f64::from(target) / f64::from(a.as3_scale);
            if set_num(base, mgr, a.gfx_root, &path, as3_target) {
                a.last_as3 = target;
            }
        }
    }
    #[cfg(feature = "debug")]
    if want != applied {
        for a in anchors.iter() {
            tracing::info!(
                node = format!("{:#x}", a.node),
                gfx = format!("{:#x}", a.gfx_root),
                base = a.base_margin,
                margin = node_f32(a.node, NODE_MARGINS + 12),
                world = node_f32(a.node, NODE_WORLD + 28),
                as3_y = as3_get(base, mgr, a.gfx_root, &format!("root.{}.y", a.name))
                    .map(|o| o.text())
                    .unwrap_or_else(|| "none".to_owned()),
                scale = a.as3_scale,
                "horizon ui reserve: anchor at shift change"
            );
        }
    }
    RESERVE_SHIFT.store(want, Ordering::Relaxed);
    #[cfg(feature = "debug")]
    if want != applied {
        tracing::info!(
            want,
            prompt = format!("{prompt_root:#x}"),
            interact = format!("{interact_root:#x}"),
            containers = anchors.len(),
            "horizon ui reserve: shift"
        );
    }
    moved
}

/// The button-prompt strip's movie (the full-screen `generic_movie` with one child) and the
/// interaction-prompt movie (`hud1`), re-resolved now and then because the game rebuilds its
/// movie list.
fn reserve_roots(base: u64, mgr: u64, movies: &[MovieSel], now_ms: i64) -> (u64, u64) {
    let valid = |r: u64| r != 0 && read_u64_local(r).unwrap_or(0) == base + AS3_ROOT_VTABLE_RVA;
    let mut prompt = RESERVE_PROMPT_ROOT.load(Ordering::Relaxed);
    let mut interact = RESERVE_INTERACT_ROOT.load(Ordering::Relaxed);
    let stale = now_ms.saturating_sub(RESERVE_ROOTS_AT.load(Ordering::Relaxed)) > 2000;
    if stale || !valid(prompt) || !valid(interact) {
        RESERVE_ROOTS_AT.store(now_ms, Ordering::Relaxed);
        prompt = 0;
        interact = 0;
        for m in movies {
            if prompt == 0 && m.name == "generic_movie" {
                let n = num_of(as3_get(base, mgr, m.root, "root.numChildren"));
                if (n - 1.0).abs() < 0.5 {
                    let w = num_of(as3_get(base, mgr, m.root, "root.stage.stageWidth"));
                    let h = num_of(as3_get(base, mgr, m.root, "root.stage.stageHeight"));
                    if w > 1000.0 && h > 1000.0 {
                        prompt = m.root;
                    }
                }
            }
            if interact == 0 && m.tag == "hud1" {
                interact = m.root;
            }
        }
        RESERVE_PROMPT_ROOT.store(prompt, Ordering::Relaxed);
        RESERVE_INTERACT_ROOT.store(interact, Ordering::Relaxed);
    }
    (prompt, interact)
}

/// Whether a movie root is showing; `None` when the property cannot be read (then assume shown so a
/// newly appearing UI never keeps the gauge drawn over it).
fn root_visible(base: u64, mgr: u64, root: u64) -> Option<bool> {
    match as3_get(base, mgr, root, "root.visible")? {
        Out::Bool(b) => Some(b),
        Out::Int(v) => Some(v != 0),
        Out::UInt(v) => Some(v != 0),
        Out::Num(v) => Some(v != 0.0),
        _ => None,
    }
}

fn node_f32(node: u64, off: u64) -> f32 {
    read_u32_local(node + off).map(f32::from_bits).unwrap_or(0.0)
}

fn write_f32(at: u64, v: f32) {
    let bytes = v.to_le_bytes();
    let mut done = 0usize;
    // SAFETY: writing this process's own memory.
    unsafe {
        WriteProcessMemory(GetCurrentProcess(), at as *mut _, bytes.as_ptr().cast(), 4, &mut done);
    }
}

/// Debug: prints the fwui layout trees of the prompt and interaction movies so a bottom-right
/// child container (one the game does not reset on show) can be found.
#[cfg(feature = "debug")]
#[allow(dead_code)]
fn log_prompt_trees(base: u64, mgr: u64, movies: &[MovieSel], prompt_root: u64, interact_root: u64) {
    static LAST: Mutex<Vec<(u64, i64)>> = Mutex::new(Vec::new());
    let now = clock_ms();
    for (label, root) in [("prompt", prompt_root), ("interact", interact_root)] {
        let Some(m) = movies.iter().find(|m| m.root == root) else { continue };
        if root == 0 {
            continue;
        }
        {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = last.iter_mut().find(|e| e.0 == root) {
                if now.saturating_sub(e.1) < 3000 {
                    continue;
                }
                e.1 = now;
            } else {
                last.push((root, now));
            }
        }
        let Some(wrapper) = read_u64_local(m.comp + COMPONENT_UI_VIEW) else { continue };
        if wrapper == 0 {
            continue;
        }
        let Some(view) = read_u64_local(wrapper + 0x10) else { continue };
        if view == 0 {
            continue;
        }
        tracing::info!(
            label,
            movie = %m.tag,
            name = %m.name,
            comp = format!("{:#x}", m.comp),
            root = format!("{root:#x}"),
            view = format!("{view:#x}"),
            view_vt = format!("{:#x}", read_u64_local(view).unwrap_or(0).wrapping_sub(base)),
            "horizon ui reserve: prompt layout tree begin"
        );
        let mut budget = 80usize;
        dump_layout_children(base, mgr, root, view, label, 0, &mut budget);
        tracing::info!(label, "horizon ui reserve: prompt layout tree end");
    }
}

#[cfg(feature = "debug")]
#[allow(dead_code)]
fn dump_layout_children(
    base: u64,
    mgr: u64,
    root: u64,
    parent_node: u64,
    label: &str,
    depth: usize,
    budget: &mut usize,
) {
    if depth > 3 || *budget == 0 {
        return;
    }
    let n = read_u32_local(parent_node + NODE_KIDS).unwrap_or(0).min(16) as usize;
    let Some(arr) = read_u64_local(parent_node + NODE_KID_ARRAY) else { return };
    if arr == 0 {
        return;
    }
    for i in 0..n {
        if *budget == 0 {
            return;
        }
        let Some(node) = read_u64_local(arr + 8 * i as u64) else { continue };
        if node == 0 {
            continue;
        }
        *budget -= 1;
        let vt = read_u64_local(node).unwrap_or(0).wrapping_sub(base);
        let x = node_f32(node, NODE_WORLD + 24);
        let y = node_f32(node, NODE_WORLD + 28);
        let w = node_f32(node, NODE_WORLD + 16);
        let h = node_f32(node, NODE_WORLD + 20);
        let m0 = node_f32(node, NODE_MARGINS);
        let m1 = node_f32(node, NODE_MARGINS + 4);
        let m2 = node_f32(node, NODE_MARGINS + 8);
        let mb = node_f32(node, NODE_MARGINS + 12);
        let kids = read_u32_local(node + NODE_KIDS).unwrap_or(0);
        let hex = format!("{node:016X}");
        let bottom_right = vt == VT_VIEWBOX_RVA && is_bottom_right(node);
        let mirror = as3_get(base, mgr, root, &format!("root.{hex}.y"))
            .map(|o| o.text())
            .unwrap_or_else(|| "none".to_owned());
        tracing::info!(
            label,
            depth,
            i,
            node = format!("{node:#x}"),
            name = %hex,
            vt = format!("{vt:#x}"),
            x,
            y,
            w,
            h,
            margins = %format!("{m0:.1},{m1:.1},{m2:.1},{mb:.1}"),
            kids,
            bottom_right,
            mirror = %mirror,
            "horizon ui reserve: prompt layout node"
        );
        if kids > 0 {
            dump_layout_children(base, mgr, root, node, label, depth + 1, budget);
        }
    }
}

/// Finds the bottom-right layout containers: the viewbox children of each movie's fwui layout tree
/// whose anchor is the bottom-right corner (their bottom edge is the parent's bottom edge, their
/// right edge the parent's right edge). The movie's fwui view is reached from its draw-list
/// component; the AS3 instance name of the node is its address in hex, so the movie root the node
/// is mirrored under is the one that resolves `root.<name>.y`.
fn refresh_anchors(
    base: u64,
    mgr: u64,
    movies: &[MovieSel],
    interact_root: u64,
    anchors: &mut Vec<LayoutAnchor>,
) {
    // A node the game briefly makes unreachable (movie rebuild, layout refresh) is kept: dropping
    // and re-adding it would lose its true base margin while its margin still carries our shift.
    anchors.retain(|a| {
        read_u64_local(a.node).unwrap_or(0) == base + VT_VIEWBOX_RVA
            && read_u64_local(a.node + NODE_PARENT).unwrap_or(0) != 0
    });
    let mut found: Vec<(u64, String, u64, f32)> = Vec::new();
    for (_name, comp) in crate::bench_route::movie_components() {
        let Some(wrapper) = read_u64_local(comp + COMPONENT_UI_VIEW) else { continue };
        if wrapper == 0 {
            continue;
        }
        let Some(view) = read_u64_local(wrapper + 0x10) else { continue };
        if view == 0 || read_u64_local(view).unwrap_or(0) != base + VT_MOVIEVIEW_RVA {
            continue;
        }
        let n = read_u32_local(view + NODE_KIDS).unwrap_or(0).min(8) as usize;
        let Some(arr) = read_u64_local(view + NODE_KID_ARRAY) else { continue };
        if arr == 0 {
            continue;
        }
        for i in 0..n {
            let Some(top) = read_u64_local(arr + 8 * i as u64) else { continue };
            if top == 0 {
                continue;
            }
            let kn = read_u32_local(top + NODE_KIDS).unwrap_or(0).min(32) as usize;
            let Some(ka) = read_u64_local(top + NODE_KID_ARRAY) else { continue };
            if ka == 0 {
                continue;
            }
            for j in 0..kn {
                let Some(node) = read_u64_local(ka + 8 * j as u64) else { continue };
                if node == 0 || read_u64_local(node).unwrap_or(0) != base + VT_VIEWBOX_RVA {
                    continue;
                }
                if !is_bottom_right(node) {
                    continue;
                }
                let name = format!("{node:016X}");
                // The interaction movie is shifted as a whole through its root; the prompt movie's
                // own bottom-right container is shifted here instead, so it is accepted as a
                // layout anchor.
                let mut gfx_root = 0u64;
                let mut mirror_y = f64::NAN;
                for m in movies {
                    if m.root == interact_root {
                        continue;
                    }
                    if let Some(Out::Num(v)) = as3_get(base, mgr, m.root, &format!("root.{name}.y")) {
                        gfx_root = m.root;
                        mirror_y = v;
                        break;
                    }
                }
                if gfx_root == 0 {
                    continue;
                }
                let world_y = f64::from(node_f32(node, NODE_WORLD + 28));
                let ratio = if mirror_y.abs() > 0.1 && world_y.abs() > 1.0 {
                    (world_y / mirror_y) as f32
                } else {
                    0.0
                };
                found.push((node, name, gfx_root, ratio));
            }
        }
    }
    for (node, name, gfx_root, ratio) in found {
        if let Some(a) = anchors.iter_mut().find(|a| a.node == node) {
            a.name = name;
            a.gfx_root = gfx_root;
            continue;
        }
        let cur_margin = node_f32(node, NODE_MARGINS + 12);
        // The layout coordinates are 20x the movie's AS3 coordinate space. Only use the live
        // ratio when it is plausible; during a layout pass the two values can briefly disagree.
        let fallback = anchors
            .first()
            .map(|a| a.as3_scale)
            .filter(|s| *s > 1.0 && *s < 100.0)
            .unwrap_or(20.0);
        let as3_scale = if ratio > 1.0 && ratio < 100.0 { ratio } else { fallback };
        anchors.push(LayoutAnchor {
            node,
            name,
            // The node was never written by us before, so its current margin is the game's base.
            base_margin: cur_margin.max(0.0),
            last_margin: cur_margin,
            gfx_root,
            as3_scale,
            last_as3: f32::NAN,
        });
    }
}

/// Whether the node is anchored to the bottom-right corner of its parent: its bottom edge plus
/// its bottom margin is the parent's bottom edge, and its right edge the parent's right edge.
fn is_bottom_right(node: u64) -> bool {
    let Some(parent) = read_u64_local(node + NODE_PARENT) else { return false };
    if parent == 0 {
        return false;
    }
    let pw = node_f32(parent, NODE_WORLD + 16);
    let ph = node_f32(parent, NODE_WORLD + 20);
    let px = node_f32(parent, NODE_WORLD + 24);
    let py = node_f32(parent, NODE_WORLD + 28);
    let w = node_f32(node, NODE_WORLD + 16);
    let h = node_f32(node, NODE_WORLD + 20);
    let x = node_f32(node, NODE_WORLD + 24);
    let y = node_f32(node, NODE_WORLD + 28);
    let mb = node_f32(node, NODE_MARGINS + 12);
    if w < 100.0 || h < 100.0 {
        return false;
    }
    (y + h + mb - (py + ph)).abs() < 6.0 && (x + w - (px + pw)).abs() < 6.0
}

fn set_num(base: u64, mgr: u64, root: u64, path: &str, v: f64) -> bool {
    let value = Value { kind: VALUE_NUMBER, data: v.to_bits(), ..Value::empty() };
    as3_set(base, mgr, root, path, &value)
}

#[cfg_attr(not(feature = "debug"), allow(dead_code))]
struct MovieSel {
    index: i32,
    name: String,
    tag: String,
    comp: u64,
    root: u64,
}

fn resolve_movies(base: u64) -> (u64, Vec<MovieSel>) {
    let mgr = read_u64_local(base + UI_SCENE_MGR_RVA).unwrap_or(0);
    let mut out = Vec::new();
    let mut hud_n = 0;
    for (i, (name, comp)) in crate::bench_route::movie_components().iter().enumerate() {
        let Some(view) = read_u64_local(comp + MOVIE_COMPONENT_VIEW) else { continue };
        if view == 0 {
            continue;
        }
        let state = read_u32_local(view + MOVIE_VIEW_STATE).unwrap_or(0);
        let Some(movie) = read_u64_local(view + MOVIE_VIEW_MOVIE) else { continue };
        if movie == 0 {
            continue;
        }
        let Some(root) = read_u64_local(movie + MOVIE_ROOT) else { continue };
        if root == 0 || state != MOVIE_VIEW_STATE_READY {
            continue;
        }
        if read_u64_local(root).unwrap_or(0) != base + AS3_ROOT_VTABLE_RVA {
            continue;
        }
        let tag = if name == "hud" {
            hud_n += 1;
            format!("hud{hud_n}")
        } else {
            String::new()
        };
        out.push(MovieSel {
            index: (i + 1) as i32,
            name: name.clone(),
            tag,
            comp: *comp,
            root,
        });
    }
    (mgr, out)
}

#[cfg(feature = "debug")]
fn pick<'a>(movies: &'a [MovieSel], sel: &str) -> Option<&'a MovieSel> {
    movies
        .iter()
        .find(|m| !m.tag.is_empty() && m.tag == sel)
        .or_else(|| {
            sel.parse::<i32>()
                .ok()
                .and_then(|n| movies.iter().find(|m| m.index == n))
        })
        .or_else(|| movies.iter().find(|m| m.name == sel))
}

#[cfg(feature = "debug")]
fn parse_args(args: &[&str]) -> (Vec<Value>, Vec<CString>) {
    let mut vals = Vec::new();
    let mut keep = Vec::new();
    for a in args {
        let v = if let Some(rest) = a.strip_prefix("i:") {
            Value {
                kind: VALUE_INT,
                data: rest.parse::<i32>().unwrap_or(0) as u32 as u64,
                ..Value::empty()
            }
        } else if let Some(rest) = a.strip_prefix("u:") {
            Value {
                kind: VALUE_UINT,
                data: rest.parse::<u32>().unwrap_or(0) as u64,
                ..Value::empty()
            }
        } else if let Some(rest) = a.strip_prefix("n:") {
            Value {
                kind: VALUE_NUMBER,
                data: rest.parse::<f64>().unwrap_or(0.0).to_bits(),
                ..Value::empty()
            }
        } else if let Some(rest) = a.strip_prefix("b:") {
            Value {
                kind: VALUE_BOOL,
                data: u64::from(rest != "0"),
                ..Value::empty()
            }
        } else if let Some(rest) = a.strip_prefix("s:") {
            let cs = CString::new(rest).unwrap_or_default();
            let v = Value {
                kind: VALUE_STRING,
                data: cs.as_ptr() as u64,
                ..Value::empty()
            };
            keep.push(cs);
            v
        } else {
            Value {
                kind: VALUE_INT,
                data: a.parse::<i32>().unwrap_or(0) as u32 as u64,
                ..Value::empty()
            }
        };
        vals.push(v);
    }
    (vals, keep)
}

#[cfg(feature = "debug")]
fn run_commands(base: u64, text: &str) -> String {
    let mut out = String::new();
    let (mgr, movies) = resolve_movies(base);
    if mgr == 0 {
        return "no ui scene manager\n".to_owned();
    }
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts[0] {
            "list" => {
                for m in &movies {
                    let kids = num_of(as3_get(base, mgr, m.root, "root.numChildren"));
                    out.push_str(&format!(
                        "{} idx={} name={} comp={:#x} root={:#x} kids={}\n",
                        m.tag, m.index, m.name, m.comp, m.root, kids as i32
                    ));
                }
            }
            "get" if parts.len() >= 3 => {
                let Some(m) = pick(&movies, parts[1]) else {
                    out.push_str(&format!("? movie {line}\n"));
                    continue;
                };
                let got = as3_get(base, mgr, m.root, parts[2]);
                out.push_str(&format!(
                    "get {} {} -> {}\n",
                    parts[1],
                    parts[2],
                    got.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned())
                ));
            }
            "setn" | "setb" | "seti" if parts.len() >= 4 => {
                let Some(m) = pick(&movies, parts[1]) else {
                    out.push_str(&format!("? movie {line}\n"));
                    continue;
                };
                let v = if parts[0] == "setn" {
                    Value {
                        kind: VALUE_NUMBER,
                        data: parts[3].parse::<f64>().unwrap_or(0.0).to_bits(),
                        ..Value::empty()
                    }
                } else if parts[0] == "setb" {
                    Value {
                        kind: VALUE_BOOL,
                        data: u64::from(parts[3] != "0"),
                        ..Value::empty()
                    }
                } else {
                    Value {
                        kind: VALUE_INT,
                        data: parts[3].parse::<i32>().unwrap_or(0) as u32 as u64,
                        ..Value::empty()
                    }
                };
                let ok = as3_set(base, mgr, m.root, parts[2], &v);
                let back = as3_get(base, mgr, m.root, parts[2]);
                out.push_str(&format!(
                    "set {} {} {} -> ok={} back={}\n",
                    parts[1],
                    parts[2],
                    parts[3],
                    ok,
                    back.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned())
                ));
            }
            "call" if parts.len() >= 3 => {
                let Some(m) = pick(&movies, parts[1]) else {
                    out.push_str(&format!("? movie {line}\n"));
                    continue;
                };
                let (vals, _keep) = parse_args(&parts[3..]);
                let got = as3_call(base, mgr, m.root, parts[2], &vals, None);
                out.push_str(&format!(
                    "call {} {} -> {}\n",
                    parts[1],
                    parts[2],
                    got.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned())
                ));
            }
            "probe" if parts.len() >= 2 => {
                let Some(m) = pick(&movies, parts[1]) else {
                    out.push_str(&format!("? movie {line}\n"));
                    continue;
                };
                let kids = num_of(as3_get(base, mgr, m.root, "root.numChildren")) as usize;
                out.push_str(&format!("probe {} kids={}\n", parts[1], kids));
                for i in 0..kids.min(24) {
                    let args = [int_arg(i as i32)];
                    let Some(mut raw) = as3_invoke_raw(base, mgr, m.root, "root.getChildAt", &args) else {
                        out.push_str(&format!("  {i}: invoke failed\n"));
                        continue;
                    };
                    let obj = raw.object;
                    let data = raw.data;
                    let ovt = read_u64_local(obj).unwrap_or(0);
                    let dvt = read_u64_local(data).unwrap_or(0);
                    out.push_str(&format!(
                        "  {i}: kind={:#x} obj={:#x}(vt img+{:#x}) data={:#x}(vt img+{:#x})\n",
                        raw.kind,
                        obj,
                        ovt.wrapping_sub(base),
                        data,
                        dvt.wrapping_sub(base)
                    ));
                    let _ = take_value(base, &mut raw);
                }
            }
            "shift" if parts.len() >= 2 => {
                let v = parts[1].parse::<i32>().unwrap_or(0);
                RESERVE_FORCE.store(v, Ordering::Relaxed);
                out.push_str(&format!("shift {v} (applied {})\n", RESERVE_SHIFT.load(Ordering::Relaxed)));
            }
            _ => out.push_str(&format!("? {line}\n")),
        }
    }
    out
}

fn read_local(at: u64, len: usize) -> Option<Vec<u8>> {
    if at < 0x1_0000 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let mut read = 0usize;
    // SAFETY: reading this process's memory into our buffer.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            buf.as_mut_ptr().cast(),
            len,
            &mut read,
        )
    };
    if ok == 0 || read < len {
        return None;
    }
    Some(buf)
}

fn read_u64_local(at: u64) -> Option<u64> {
    let b = read_local(at, 8)?;
    Some(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn read_u32_local(at: u64) -> Option<u32> {
    let b = read_local(at, 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_cstr(at: u64) -> Option<String> {
    if at < 0x1_0000 {
        return None;
    }
    let mut buf = vec![0u8; 512];
    let mut read = 0usize;
    // SAFETY: reading this process's memory into our buffer.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            at as *const _,
            buf.as_mut_ptr().cast(),
            512,
            &mut read,
        )
    };
    if ok == 0 || read == 0 {
        return None;
    }
    let end = buf[..read].iter().position(|&b| b == 0).unwrap_or(read);
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

fn lock_enter(base: u64, at: u64) {
    // SAFETY: the game's recursive lock at the UI scene manager.
    let f: extern "C" fn(u64) = unsafe { std::mem::transmute(base + LOCK_ENTER_RVA) };
    f(at);
}

fn lock_leave(base: u64, at: u64) {
    // SAFETY: paired with `lock_enter`.
    let f: extern "C" fn(u64) = unsafe { std::mem::transmute(base + LOCK_LEAVE_RVA) };
    f(at);
}

/// Copies the value out and drops the reference the game gave it, if any.
fn take_value(base: u64, v: &mut Value) -> Out {
    let d = v.data;
    let kind = v.kind & VALUE_TYPE_MASK;
    let managed = v.kind & VALUE_MANAGED != 0;
    let out = match kind {
        VALUE_UNDEFINED => Out::Undefined,
        VALUE_NULL => Out::Null,
        VALUE_BOOL => Out::Bool(d & 0xff != 0),
        VALUE_INT => Out::Int(d as u32 as i32),
        VALUE_UINT => Out::UInt(d as u32),
        VALUE_NUMBER => Out::Num(f64::from_bits(d)),
        VALUE_STRING => {
            let text = if managed && d != 0 {
                read_u64_local(d).unwrap_or(0)
            } else {
                d
            };
            Out::Str(read_cstr(text).unwrap_or_default())
        }
        k => Out::Other(k),
    };
    if managed {
        // SAFETY: a managed value the game just filled.
        let release: extern "C" fn(*mut Value, u64) =
            unsafe { std::mem::transmute(base + GFX_VALUE_RELEASE_RVA) };
        release(v, d);
    }
    out
}

fn as3_get(base: u64, mgr: u64, root: u64, path: &str) -> Option<Out> {
    let path = CString::new(path).ok()?;
    let table = read_u64_local(root)?;
    let f_at = read_u64_local(table + VT_GET_VARIABLE)?;
    // SAFETY: the AS3 root vtable slot checked by the caller.
    let f: extern "C" fn(u64, *mut Value, *const i8) -> bool = unsafe { std::mem::transmute(f_at) };
    let mut out = Value::empty();
    lock_enter(base, mgr + MGR_LOCK);
    let ok = f(root, &mut out, path.as_ptr());
    lock_leave(base, mgr + MGR_LOCK);
    if !ok {
        return None;
    }
    Some(take_value(base, &mut out))
}

#[cfg(feature = "debug")]
fn as3_call(base: u64, mgr: u64, root: u64, path: &str, args: &[Value], keep: Option<&str>) -> Option<Out> {
    let path = CString::new(path).ok()?;
    let keep = match keep {
        Some(k) => Some(CString::new(k).ok()?),
        None => None,
    };
    let table = read_u64_local(root)?;
    let invoke_at = read_u64_local(table + VT_INVOKE)?;
    let set_at = read_u64_local(table + VT_SET_VARIABLE)?;
    // SAFETY: the AS3 root vtable slots checked by the caller.
    let invoke: extern "C" fn(u64, *const i8, *mut Value, *const Value, u32) -> bool =
        unsafe { std::mem::transmute(invoke_at) };
    let set: extern "C" fn(u64, *const i8, *const Value, u32) -> bool =
        unsafe { std::mem::transmute(set_at) };
    let mut out = Value::empty();
    lock_enter(base, mgr + MGR_LOCK);
    let ok = invoke(root, path.as_ptr(), &mut out, args.as_ptr(), args.len() as u32);
    let ok = ok
        && keep
            .as_ref()
            .is_none_or(|k| set(root, k.as_ptr(), &out, 1));
    lock_leave(base, mgr + MGR_LOCK);
    if !ok {
        return None;
    }
    Some(take_value(base, &mut out))
}

#[cfg(feature = "debug")]
fn int_arg(v: i32) -> Value {
    Value {
        kind: VALUE_INT,
        data: v as u32 as u64,
        ..Value::empty()
    }
}

fn as3_set(base: u64, mgr: u64, root: u64, path: &str, value: &Value) -> bool {
    let Ok(path) = CString::new(path) else { return false };
    let Some(table) = read_u64_local(root) else { return false };
    let Some(at) = read_u64_local(table + VT_SET_VARIABLE) else { return false };
    // SAFETY: the AS3 root vtable slot checked by the caller.
    let set: extern "C" fn(u64, *const i8, *const Value, u32) -> bool = unsafe { std::mem::transmute(at) };
    lock_enter(base, mgr + MGR_LOCK);
    let ok = set(root, path.as_ptr(), value, 1);
    lock_leave(base, mgr + MGR_LOCK);
    ok
}

#[cfg(feature = "debug")]
fn as3_invoke_raw(base: u64, mgr: u64, root: u64, path: &str, args: &[Value]) -> Option<Value> {
    let path = CString::new(path).ok()?;
    let table = read_u64_local(root)?;
    let invoke_at = read_u64_local(table + VT_INVOKE)?;
    // SAFETY: the AS3 root vtable slot checked by the caller.
    let invoke: extern "C" fn(u64, *const i8, *mut Value, *const Value, u32) -> bool =
        unsafe { std::mem::transmute(invoke_at) };
    let mut out = Value::empty();
    lock_enter(base, mgr + MGR_LOCK);
    let ok = invoke(root, path.as_ptr(), &mut out, args.as_ptr(), args.len() as u32);
    lock_leave(base, mgr + MGR_LOCK);
    ok.then_some(out)
}

#[cfg(feature = "debug")]
fn probe_basics(base: u64, mgr: u64, root: u64, index: i32, count: usize) {
    for p in ["root.name", "root[0]", "root.0", "root.getChildAt(0)", "root.getChildAt(0).name"] {
        let got = as3_get(base, mgr, root, p);
        tracing::info!(
            index,
            path = p,
            value = got.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned()),
            "horizon ui reserve: as3 path test"
        );
    }
    for i in 0..count.min(12) {
        let args = [int_arg(i as i32)];
        let Some(mut raw) = as3_invoke_raw(base, mgr, root, "root.getChildAt", &args) else { continue };
        let data = raw.data;
        let mut obj = 0u64;
        let mut vt = 0u64;
        if data >= 0x1_0000 {
            obj = read_u64_local(data + 0x28).unwrap_or(0);
            if obj >= 0x1_0000 {
                vt = read_u64_local(obj).unwrap_or(0);
            }
        }
        tracing::info!(
            index,
            i,
            data = format!("{data:#x}"),
            obj = format!("{obj:#x}"),
            obj_vt = format!("{:#x}", vt.wrapping_sub(base)),
            "horizon ui reserve: as3 kid"
        );
        if obj >= 0x1_0000 {
            dump_object(base, index, i as i32, obj, "obj");
        }
        if data >= 0x1_0000 {
            for off in [0x18u64, 0x20, 0x40] {
                if let Some(p) = read_u64_local(data + off)
                    && p >= 0x1_0000
                {
                    dump_object(base, index, i as i32, p, &format!("if+{off:#x}"));
                }
            }
        }
        let _ = take_value(base, &mut raw);
    }
}

#[cfg(feature = "debug")]
fn dump_object(_base: u64, index: i32, i: i32, addr: u64, label: &str) {
    let Some(body) = read_local(addr, 0x300) else { return };
    let mut strings = Vec::new();
    for (k, ch) in body.chunks_exact(8).enumerate() {
        let v = u64::from_le_bytes([ch[0], ch[1], ch[2], ch[3], ch[4], ch[5], ch[6], ch[7]]);
        if v >= 0x1_0000
            && let Some(s) = read_cstr(v)
            && s.len() >= 3
            && s.chars().all(|c| c.is_ascii_graphic() || c == ' ')
        {
            strings.push(format!("+{:#x}={s}", k * 8));
        }
    }
    let mut floats = Vec::new();
    for (k, ch) in body.chunks_exact(4).enumerate() {
        let f = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
        if f.is_finite() && f.abs() >= 0.5 && f.abs() <= 4200.0 {
            floats.push(format!("+{:#x}={f:.2}", k * 4));
        }
    }
    floats.truncate(32);
    tracing::info!(
        index,
        i,
        label,
        addr = format!("{addr:#x}"),
        strings = ?strings,
        floats = ?floats,
        "horizon ui reserve: as3 mem"
    );
}

fn num_of(o: Option<Out>) -> f32 {
    match o {
        Some(Out::Num(n)) => n as f32,
        Some(Out::Int(i)) => i as f32,
        Some(Out::UInt(u)) => u as f32,
        _ => 0.0,
    }
}

#[cfg(feature = "debug")]
fn probe_movies() {
    let base = crate::bench_route::image_base();
    if base == 0 {
        return;
    }
    let movies = crate::bench_route::movie_components();
    let names: Vec<String> = movies.iter().map(|(n, c)| format!("{n}@{c:#x}")).collect();
    tracing::info!(names = %names.join(","), "horizon ui reserve: as3 movies");
    let Some(mgr) = read_u64_local(base + UI_SCENE_MGR_RVA) else { return };
    if mgr == 0 {
        tracing::info!("horizon ui reserve: no ui scene manager");
        return;
    }
    let mut index = 0;
    for (name, comp) in &movies {
        index += 1;
        let Some(view) = read_u64_local(comp + MOVIE_COMPONENT_VIEW) else { continue };
        if view == 0 {
            continue;
        }
        let state = read_u32_local(view + MOVIE_VIEW_STATE).unwrap_or(0);
        let Some(movie) = read_u64_local(view + MOVIE_VIEW_MOVIE) else { continue };
        if movie == 0 {
            continue;
        }
        let Some(root) = read_u64_local(movie + MOVIE_ROOT) else { continue };
        if root == 0 {
            continue;
        }
        let root_vt = read_u64_local(root).unwrap_or(0);
        tracing::info!(
            index,
            movie = %name,
            comp = format!("{comp:#x}"),
            view = format!("{view:#x}"),
            state,
            movie_ptr = format!("{movie:#x}"),
            root = format!("{root:#x}"),
            root_vt = format!("{:#x}", root_vt.wrapping_sub(base)),
            "horizon ui reserve: as3 movie"
        );
        if state != MOVIE_VIEW_STATE_READY || root_vt != base + AS3_ROOT_VTABLE_RVA {
            continue;
        }
        let w = num_of(as3_get(base, mgr, root, "root.stage.stageWidth"));
        let h = num_of(as3_get(base, mgr, root, "root.stage.stageHeight"));
        let n = num_of(as3_get(base, mgr, root, "root.numChildren"));
        tracing::info!(index, w, h, num_children = n, "horizon ui reserve: as3 stage");
        if name == "hud" && n > 0.0 {
            probe_basics(base, mgr, root, index, n as usize);
        }
        if name == "hud" {
            for cand in [
                "root.VB_BottomRightCorner",
                "root.PAN_BottomRightCorner",
                "root.STACK_BottomRightCorner",
                "root.PAN_PromptStripPositioner",
                "root.MV_HUD",
                "root.PAN_BottomRight",
            ] {
                let got = as3_get(base, mgr, root, cand);
                tracing::info!(
                    index,
                    path = cand,
                    value = got.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned()),
                    "horizon ui reserve: as3 named"
                );
            }
        }
        if name == "minimap" {
            continue;
        }
        let mut left = if name == "hud" { 70usize } else { 30usize };
        walk_as3(base, mgr, root, name, index, 0, "root", &mut left);
    }
}

#[cfg(feature = "debug")]
#[allow(clippy::too_many_arguments)]
fn walk_as3(
    base: u64,
    mgr: u64,
    root: u64,
    movie_name: &str,
    index: i32,
    depth: usize,
    parent: &str,
    left: &mut usize,
) {
    if *left == 0 || depth > 4 {
        return;
    }
    let kids = num_of(as3_get(base, mgr, root, &format!("{parent}.numChildren")));
    let count = (kids as usize).min(24);
    for i in 0..count {
        if *left == 0 {
            return;
        }
        let child_var = format!("__hzn_p{}", depth + 1);
        let keep = format!("root.{child_var}");
        let args = [int_arg(i as i32)];
        let call_path = format!("{parent}.getChildAt");
        let call_ret = as3_call(base, mgr, root, &call_path, &args, Some(&keep));
        let at = format!("root.{child_var}");
        let kept = as3_get(base, mgr, root, &at);
        tracing::info!(
            movie = %movie_name,
            index,
            depth,
            i,
            call = call_ret.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned()),
            kept = kept.as_ref().map(|o| o.text()).unwrap_or_else(|| "none".to_owned()),
            "horizon ui reserve: as3 call"
        );
        let cname = as3_get(base, mgr, root, &format!("{at}.name"))
            .map(|o| o.text())
            .unwrap_or_else(|| "?".to_owned());
        let x = num_of(as3_get(base, mgr, root, &format!("{at}.x")));
        let y = num_of(as3_get(base, mgr, root, &format!("{at}.y")));
        let w = num_of(as3_get(base, mgr, root, &format!("{at}.width")));
        let h = num_of(as3_get(base, mgr, root, &format!("{at}.height")));
        let vis = as3_get(base, mgr, root, &format!("{at}.visible"))
            .map(|o| o.text())
            .unwrap_or_else(|| "?".to_owned());
        let ck = num_of(as3_get(base, mgr, root, &format!("{at}.numChildren")));
        tracing::info!(
            movie = %movie_name,
            index,
            depth,
            i,
            node = %format!("{parent}[{i}]"),
            name = cname,
            x,
            y,
            w,
            h,
            visible = %vis,
            kids = ck,
            "horizon ui reserve: as3 node"
        );
        *left -= 1;
        if ck > 0.0 {
            walk_as3(base, mgr, root, movie_name, index, depth + 1, &at, left);
        }
    }
}
