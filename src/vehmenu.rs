//! The vehicle menu over the game, on the key `crate::input::toggle_key` reads (F4 unless
//! `HORIZON_MENU_KEY` names another): the tune of the car the player sits in -- engine power, top
//! speed, car volume, engine sound, cammed idle, handling, wheels and stance -- and the tunes saved per car
//! model.
//! Driven like the settings menu (F10): arrows or the d-pad / left stick, Enter or A, Escape or B; while
//! it is open the title gets no pad or keyboard input. The tune reaches the game in its script tick
//! (`crate::bench_route`). `HORIZON_VEH_MENU=0`: off.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::lang::{self, fill};
use crate::settings::{BACK, CONFIRM, DOWN, LEFT, RESET, RIGHT, SECTION_NEXT, SECTION_PREV, UP};

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(70);
/// Rows of the list shown at once; it scrolls past them.
const VISIBLE: usize = 12;

/// What the menu's look costs to build, for the beat: how many, their total and their worst, in µs.
static LOOKS: AtomicU64 = AtomicU64::new(0);
static LOOK_US: AtomicU64 = AtomicU64::new(0);
static LOOK_WORST: AtomicU64 = AtomicU64::new(0);

/// Takes what the looks cost since the last take: (count, total µs, worst µs).
pub fn take_look_cost() -> (u64, u64, u64) {
    (LOOKS.swap(0, Ordering::Relaxed), LOOK_US.swap(0, Ordering::Relaxed), LOOK_WORST.swap(0, Ordering::Relaxed))
}

/// A row of the top list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Power,
    Top,
    Handling(crate::horizon_tune::HRow),
    Wheels(crate::horizon_tune::WRow),
    Volume,
    EngineSound,
    Cam,
    Language,
}

/// The top list's rows, with the sections they start.
fn rows() -> &'static [(Row, Option<&'static str>)] {
    use crate::horizon_tune::{HRow as H, WRow as W};
    static ROWS: std::sync::OnceLock<Vec<(Row, Option<&'static str>)>> = std::sync::OnceLock::new();
    ROWS.get_or_init(|| {
        // Tuning only: one section a part of the car; Page Up and Page Down move between them. Each
        // section holds enough rows to be worth a stop.
        vec![
            (Row::Power, Some("ENGINE")),
            (Row::Top, None),
            (Row::Cam, None),
            (Row::Volume, None),
            (Row::EngineSound, None),
            (Row::Handling(H::DrivePreset), Some("DRIVETRAIN")),
            (Row::Handling(H::DriveBias), None),
            (Row::Handling(H::FrontCoupling), None),
            (Row::Handling(H::FrontPreload), None),
            (Row::Handling(H::FrontLock), None),
            (Row::Handling(H::FrontAxle), None),
            (Row::Handling(H::DriveGripFront), None),
            (Row::Handling(H::DriveGripRear), None),
            (Row::Handling(H::GripFront), Some("TIRES")),
            (Row::Handling(H::GripRear), None),
            (Row::Wheels(W::WidthFront), None),
            (Row::Wheels(W::WidthRear), None),
            (Row::Handling(H::Steer), Some("ALIGNMENT")),
            (Row::Wheels(W::CamberFront), None),
            (Row::Wheels(W::CamberRear), None),
            (Row::Wheels(W::TrackFront), None),
            (Row::Wheels(W::TrackRear), None),
            (Row::Handling(H::Mass), Some("CHASSIS")),
            (Row::Handling(H::Height), None),
            (Row::Handling(H::BumpFront), None),
            (Row::Handling(H::BumpRear), None),
            (Row::Handling(H::ReboundFront), None),
            (Row::Handling(H::ReboundRear), None),
            (Row::Handling(H::SpringA), None),
            (Row::Handling(H::SpringB), None),
            (Row::Handling(H::DownforceFront), Some("AERO")),
            (Row::Handling(H::DownforceRear), None),
            (Row::Handling(H::Drag), None),
            (Row::Handling(H::Brake), Some("BRAKES")),
            (Row::Handling(H::BrakeBias), None),
            (Row::Handling(H::Handbrake), None),
            (Row::Handling(H::FinalDrive), Some("GEARING")),
            (Row::Handling(H::Gear(0)), None),
            (Row::Handling(H::Gear(1)), None),
            (Row::Handling(H::Gear(2)), None),
            (Row::Handling(H::Gear(3)), None),
            (Row::Handling(H::Gear(4)), None),
            (Row::Handling(H::Gear(5)), None),
            (Row::Handling(H::Gear(6)), None),
            (Row::Handling(H::Gear(7)), None),
            (Row::Language, Some("SETTINGS")),
        ]
    })
}

struct Menu {
    open: bool,
    /// The cursor and the first row shown, on the tuning list and on the engine sound list.
    cursor: [usize; 2],
    top: [usize; 2],
    /// The tuning screen's section (Page Up and Page Down move between them).
    section: usize,
    held: u32,
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title gets nothing until all is let go.
    swallow: bool,
    /// The engine sound list is open (its rows: stock, then `ENGINE_SOUNDS`).
    sounds: bool,
    note: Option<String>,
    /// A question waiting on an answer; while it is up, it takes every key.
    prompt: Option<Prompt>,
}

/// A question the menu asks before a step that cannot be taken back.
struct Prompt {
    question: String,
    /// Which answer is on: yes, or no (the one it opens on).
    yes: bool,
    act: Act,
}

/// What a prompt's yes does. One per step that cannot be undone.
#[derive(Clone, Copy)]
enum Act {
    Reset,
}

static MENU: std::sync::Mutex<Menu> = std::sync::Mutex::new(Menu {
    open: false,
    cursor: [0; 2],
    top: [0; 2],
    section: 0,
    held: 0,
    repeat: None,
    swallow: false,
    sounds: false,
    note: None,
    prompt: None,
});

pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HORIZON_VEH_MENU").map_or(true, |v| v.trim() != "0"))
}

pub fn is_open() -> bool {
    MENU.lock().map(|m| m.open).unwrap_or(false)
}

/// A poll's input: `held` the menu actions held (`crate::settings`' bits), `toggle` the menu's own key
/// held (`crate::input::toggle_key`), `anything` any key or button held. True while the menu takes the
/// input (the title then gets none).
pub fn input(held: u32, toggle: bool, anything: bool) -> bool {
    if !enabled() {
        return false;
    }
    let mut m = MENU.lock().unwrap_or_else(|e| e.into_inner());
    const TOGGLE: u32 = 1 << 31;
    let held = held | if toggle { TOGGLE } else { 0 };
    let pressed = held & !m.held;
    m.held = held;
    if pressed & TOGGLE != 0 {
        if m.open {
            close(&mut m);
        } else {
            m.open = true;
            m.swallow = false;
            m.note = None;
            show(&m);
        }
        return true;
    }
    if !m.open {
        if m.swallow && anything {
            return true;
        }
        m.swallow = false;
        return false;
    }
    // A question up takes every key: the arrows pick the answer, Enter takes it, Esc drops it.
    if m.prompt.is_some() {
        let mut answer = None;
        if let Some(p) = m.prompt.as_mut() {
            if pressed & DIRECTIONS != 0 {
                p.yes = !p.yes;
            } else if pressed & CONFIRM != 0 {
                answer = Some(p.yes);
            } else if pressed & BACK != 0 {
                answer = Some(false);
            }
        }
        if let Some(yes) = answer {
            let act = m.prompt.take().map(|p| p.act);
            m.note = Some(match (yes, act) {
                (true, Some(Act::Reset)) => {
                    crate::horizon_tune::reset();
                    lang::t().note_reset.to_owned()
                }
                _ => lang::t().note_unchanged.to_owned(),
            });
        }
        show(&m);
        return true;
    }
    // R: the reset question, from wherever the cursor is (not over the engine sound list).
    if pressed & RESET != 0 && !m.sounds {
        m.note = None;
        m.prompt = Some(Prompt { question: lang::t().reset_question.to_owned(), yes: false, act: Act::Reset });
        show(&m);
        return true;
    }
    let now = Instant::now();
    let mut act = pressed;
    match m.repeat {
        _ if pressed & DIRECTIONS != 0 => {
            let d = pressed & DIRECTIONS;
            m.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => m.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            m.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        act_on(&mut m, act);
        if m.open {
            show(&m);
        }
    }
    true
}

fn close(m: &mut Menu) {
    m.open = false;
    m.repeat = None;
    m.swallow = true;
    m.prompt = None;
    crate::fui::hide(crate::fui::Slot::Menu);
    crate::fui::hide(crate::fui::Slot::Prompt);
    // The edits of this session go to disk now, not after another poll.
    crate::horizon_tune::save_pending();
}

const SOUNDS: &[(&str, u32)] = crate::bench_route::enginesnd::ENGINE_SOUNDS;

/// The words of a section's key (its name is the key `sections` groups by).
fn section_name(key: &str) -> &'static str {
    let t = lang::t();
    match key {
        "ENGINE" => t.sec_engine,
        "DRIVETRAIN" => t.sec_drivetrain,
        "TIRES" => t.sec_tires,
        "ALIGNMENT" => t.sec_alignment,
        "CHASSIS" => t.sec_chassis,
        "AERO" => t.sec_aero,
        "BRAKES" => t.sec_brakes,
        "GEARING" => t.sec_gearing,
        _ => t.sec_settings,
    }
}

/// Rows of the list on the current level: the sound list's, or the current section's.
fn len(m: &Menu) -> usize {
    if m.sounds {
        return SOUNDS.len() + 1;
    }
    sec(m).2
}

/// The sections the tuning list is read in (a section starts where a section name is), as (name, first
/// row, rows).
fn sections() -> &'static [(&'static str, usize, usize)] {
    static S: std::sync::OnceLock<Vec<(&'static str, usize, usize)>> = std::sync::OnceLock::new();
    S.get_or_init(|| {
        let r = rows();
        let mut starts: Vec<(usize, &'static str)> = Vec::new();
        for (i, (_, name)) in r.iter().enumerate() {
            if let Some(name) = name {
                starts.push((i, name));
            }
        }
        starts
            .iter()
            .enumerate()
            .map(|(k, &(s, name))| (name, s, starts.get(k + 1).map_or(r.len(), |&(n, _)| n) - s))
            .collect()
    })
}

/// The section on screen: its name, its first row, and how many rows it has.
fn sec(m: &Menu) -> (&'static str, usize, usize) {
    let s = sections();
    s[m.section.min(s.len() - 1)]
}

fn act_on(m: &mut Menu, act: u32) {
    // Page Up and Page Down: the section before, the one after; the cursor starts at its top.
    if !m.sounds && act & (SECTION_NEXT | SECTION_PREV) != 0 {
        let n = sections().len();
        m.section = if act & SECTION_PREV != 0 { (m.section + n - 1) % n } else { (m.section + 1) % n };
        m.cursor[0] = 0;
        m.top[0] = 0;
        return;
    }
    let level = usize::from(m.sounds);
    let n = len(m);
    if n == 0 {
        return;
    }
    let at = m.cursor[level].min(n - 1);
    let (_, first, _) = sec(m);
    let row = (!m.sounds).then(|| rows()[first + at].0);
    // Left / Right on the language row switch it, in place.
    if row == Some(Row::Language) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::set_language(lang::cycle(act & RIGHT != 0));
        return;
    }
    // Left / Right on a tune row change it.
    if let Some(Row::Handling(h)) = row
        && act & (LEFT | RIGHT) != 0
    {
        crate::horizon_tune::step_handling(h, act & RIGHT != 0);
        return;
    }
    if row == Some(Row::Cam) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_cam(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::Volume) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_volume(act & RIGHT != 0);
        return;
    }
    if let Some(Row::Wheels(w)) = row
        && act & (LEFT | RIGHT) != 0
    {
        crate::horizon_tune::step_wheels(w, act & RIGHT != 0);
        return;
    }
    if matches!(row, Some(Row::Power | Row::Top)) && act & (LEFT | RIGHT) != 0 {
        let up = act & RIGHT != 0;
        match row {
            Some(Row::Power) => crate::horizon_tune::step_power(up),
            _ => crate::horizon_tune::step_top(up),
        }
        return;
    }
    let page = VISIBLE - 1;
    let to = if act & UP != 0 {
        if at == 0 { n - 1 } else { at - 1 }
    } else if act & DOWN != 0 {
        if at + 1 >= n { 0 } else { at + 1 }
    } else if act & LEFT != 0 {
        at.saturating_sub(page)
    } else if act & RIGHT != 0 {
        (at + page).min(n - 1)
    } else {
        at
    };
    m.cursor[level] = to;
    if to < m.top[level] {
        m.top[level] = to;
    } else if to >= m.top[level] + VISIBLE {
        m.top[level] = to + 1 - VISIBLE;
    }
    if act & BACK != 0 {
        if m.sounds {
            m.sounds = false;
        } else {
            close(m);
        }
        return;
    }
    if act & CONFIRM == 0 {
        return;
    }
    use crate::horizon_tune as tune;
    if m.sounds {
        let pick = at.checked_sub(1).map(|i| SOUNDS[i]);
        tune::set_engine_sound(pick.map(|p| p.1));
        m.note = Some(match pick {
            Some((name, _)) => fill(lang::t().note_engine, &[name]),
            None => lang::t().note_engine_own.to_owned(),
        });
        return;
    }
    match row {
        Some(Row::EngineSound) => {
            m.sounds = true;
            let now = tune::setup().engine;
            let at = now.and_then(|e| SOUNDS.iter().position(|s| s.1 == e)).map_or(0, |i| i + 1);
            m.cursor[1] = at;
            // The rows shown start at most this late, or the scroll bar's thumb would run off its track.
            m.top[1] = at.saturating_sub(VISIBLE / 2).min((SOUNDS.len() + 1).saturating_sub(VISIBLE));
        }
        _ => {}
    }
}

/// What a row shows on its right.
enum Right {
    None,
    /// A value, dim unless selected.
    Value(String),
    /// A value changed with Left / Right: its text, whether it differs from the car's own, how far along
    /// its range (0 to 1).
    Tune(String, bool, f32),
    /// A value picked among several with Left / Right; no bar.
    Choice(String),
    Switch(bool),
}

fn row_of(i: usize, setup: &crate::horizon_tune::Setup) -> (String, Right) {
    use crate::horizon_tune as tune;
    let t = lang::t();
    match rows()[i].0 {
        Row::Power => (t.row_power.to_owned(), Right::Tune(tune::power_text(setup), setup.hp.is_some() || (setup.mult - 1.0).abs() > 1e-3, tune::power_share(setup))),
        Row::Top => {
            let text = match crate::bench_route::vehicle_top_speed().map(|v| v * 2.236_936) {
                Some(b) if setup.top_add > 0 => {
                    fill(t.top_change, &[&format!("{b:.0}"), &format!("{:.0}", b + setup.top_add as f32)])
                }
                Some(b) => fill(t.top, &[&format!("{b:.0}")]),
                None if setup.top_add > 0 => fill(t.top_add, &[&setup.top_add.to_string()]),
                None => t.stock.to_owned(),
            };
            (t.row_top.to_owned(), Right::Tune(text, setup.top_add > 0, setup.top_add as f32 / tune::TOP_MOST as f32))
        }
        Row::Cam => {
            let (text, changed, share) = tune::cam_text(setup);
            (t.row_cam.to_owned(), Right::Tune(text, changed, share))
        }
        Row::EngineSound => {
            let name = setup.engine.and_then(|e| SOUNDS.iter().find(|s| s.1 == e)).map_or(t.stock, |s| s.0);
            (t.row_engine_sound.to_owned(), Right::Value(name.to_uppercase()))
        }
        Row::Volume => {
            let (text, changed, share) = tune::volume_text(setup);
            (t.row_volume.to_owned(), Right::Tune(text, changed, share))
        }
        Row::Wheels(w) => {
            let (text, changed, share) = tune::wheels_text(w, setup);
            (w.label().to_owned(), Right::Tune(text, changed, share))
        }
        Row::Handling(h) => {
            let (text, changed, share) = tune::handling_text(h, setup);
            (h.label(), Right::Tune(text, changed, share))
        }
        Row::Language => (t.row_language.to_owned(), Right::Choice(lang::native_name(lang::lang()).to_owned())),
    }
}

/// The menu's look: a racing game's garage list (`crate::fui`, `crate::fstyle`). Timed: it runs on the
/// present thread for every key repeat, so its cost is the menu's own smoothness.
fn show(m: &Menu) {
    let at = std::time::Instant::now();
    look(m);
    let took = at.elapsed().as_micros() as u64;
    LOOKS.fetch_add(1, Ordering::Relaxed);
    LOOK_US.fetch_add(took, Ordering::Relaxed);
    LOOK_WORST.fetch_max(took, Ordering::Relaxed);
}

fn look(m: &Menu) {
    use crate::fstyle::*;
    use crate::fui::{Align, Face, Layer, Slot};
    // Reads the saved tunes first, and with them the language picked last time, before any word.
    let setup = crate::horizon_tune::setup();
    let t = lang::t();
    let level = usize::from(m.sounds);
    let n = len(m);
    let at = m.cursor[level].min(n.saturating_sub(1));
    let top = m.top[level];
    let (x0, w) = (110.0f32, 640.0f32);
    let mut out = Vec::with_capacity(360);
    // A dark wash behind it, its right edge slanted.
    out.push(shaded(0.0, 0.0, x0 + w + 110.0, 1080.0, -160.0, [0.0, 0.0, 0.02, 0.55], [0.0, 0.0, 0.02, 0.40]));
    // The heading: where, the title with its pink mark, the count.
    let (sec_name, first, _) = sec(m);
    let crumb = if m.sounds {
        format!("HORIZON  /  {}", t.crumb_sound)
    } else {
        format!("HORIZON  /  {}  /  {}", t.crumb_tune, section_name(sec_name))
    };
    out.push(text(x0 + 2.0, 104.0, 21.0, Face::Title, Align::Left, PINK, crumb));
    out.push(solid(x0, 118.0, 12.0, 58.0, 10.0, PINK));
    let title = if m.sounds { t.engine_sound } else { t.tune }.to_owned();
    shadowed(&mut out, x0 + 30.0, 170.0, 68.0, Face::Title, Align::Left, WHITE, &title);
    out.push(text(x0 + w, 170.0, 28.0, Face::Title, Align::Right, DIM, format!("{} / {}", at + 1, n)));
    // The sections, a tab each, as a tuning screen's: Tab moves between them, and the strip scrolls when
    // they do not all fit.
    let mut list_top = 196.0f32;
    if !m.sounds {
        let (tab_font, tab_h, tab_gap) = (17.0f32, 32.0f32, 4.0f32);
        let widths: Vec<f32> = sections()
            .iter()
            .map(|(name, _, _)| crate::fui::measure(Face::Title, tab_font, section_name(name)) + 22.0)
            .collect();
        // The section keys at the strip's ends, as key chips: PGUP and PGDN change section.
        let (mark_font, mark_h) = (16.0f32, 24.0f32);
        let mark_w = |s: &str| crate::fui::measure(Face::Title, mark_font, s) + 14.0;
        let (left, right) = (mark_w("PGUP") + 10.0, mark_w("PGDN") + 10.0);
        let span = w - left - right;
        let mut first_tab = m.section;
        let mut used = widths[m.section];
        while first_tab > 0 && used + widths[first_tab - 1] + tab_gap <= span {
            first_tab -= 1;
            used += widths[first_tab] + tab_gap;
        }
        let mut last_tab = m.section + 1;
        while last_tab < widths.len() && used + widths[last_tab] + tab_gap <= span {
            used += widths[last_tab] + tab_gap;
            last_tab += 1;
        }
        for (label, x) in [("PGUP", x0), ("PGDN", x0 + w - mark_w("PGDN"))] {
            let mw = mark_w(label);
            out.push(solid(x, 196.0 + (tab_h - mark_h) / 2.0, mw, mark_h, 4.0, with_alpha(WHITE, 0.92)));
            out.push(text(x + mw / 2.0 + 1.0, 196.0 + tab_h / 2.0 + 6.0, mark_font, Face::Title, Align::Centre, INK, label));
        }
        let mut tx = x0 + left;
        for (i, (name, _, _)) in sections().iter().enumerate().take(last_tab).skip(first_tab) {
            let label = section_name(name);
            if i == m.section {
                out.push(solid(tx, 196.0, widths[i], tab_h, 3.0, WHITE));
                out.push(text(tx + widths[i] / 2.0, 196.0 + 22.0, tab_font, Face::Title, Align::Centre, PINK_DEEP, label));
            } else {
                out.push(solid(tx, 196.0, widths[i], tab_h, 3.0, with_alpha(WHITE, 0.06)));
                out.push(text(tx + widths[i] / 2.0, 196.0 + 22.0, tab_font, Face::Title, Align::Centre, with_alpha(WHITE, 0.55), label));
            }
            tx += widths[i] + tab_gap;
        }
        list_top = 196.0 + tab_h + 16.0;
    }
    // The rows of the section, with its scroll bar when it is longer than shown.
    let (row_h, gap) = (46.0f32, 5.0f32);
    let mut y = list_top;
    for k in top..(top + VISIBLE).min(n) {
        let i = first + k;
        let selected = k == at;
        let (label, right) = if m.sounds {
            match k.checked_sub(1) {
                None => (t.sound_row_stock.to_owned(), Right::Switch(setup.engine.is_none())),
                Some(s) => (SOUNDS[s].0.to_owned(), if setup.engine == Some(SOUNDS[s].1) { Right::Switch(true) } else { Right::None }),
            }
        } else {
            row_of(i, &setup)
        };
        if selected {
            out.push(shaded(x0 - 8.0, y - 2.0, w + 16.0, row_h + 4.0, 10.0, PINK, PINK_DEEP));
            out.push(solid(x0 - 8.0, y - 2.0, 5.0, row_h + 4.0, 10.0, WHITE));
        } else {
            out.push(panel(x0, y, w, row_h, 0.0));
        }
        let ink = if selected { WHITE } else { SOFT };
        out.push(text(x0 + 24.0, y + 31.0, 26.0, Face::Text, Align::Left, ink, label));
        let rx = x0 + w - 22.0;
        match right {
            Right::None => {}
            // A value with an action behind Enter: same size and place as a tune's, grey while unselected.
            Right::Value(v) => {
                let colour = if selected { WHITE } else { DIM };
                out.push(text(rx - 26.0, y + 31.0, 24.0, Face::Title, Align::Right, colour, v));
            }
            Right::Switch(on) => {
                let (bx, bw) = (rx - 70.0, 70.0);
                let fill = match (on, selected) {
                    (true, false) => PINK,
                    (true, true) => WHITE,
                    (false, _) => with_alpha(WHITE, 0.14),
                };
                out.push(solid(bx, y + 10.0, bw, 27.0, 7.0, fill));
                let ink = match (on, selected) {
                    (true, false) => WHITE,
                    (true, true) => PINK_DEEP,
                    (false, _) => DIM,
                };
                out.push(text(bx + bw / 2.0, y + 30.0, 19.0, Face::Title, Align::Centre, ink, if on { t.on } else { t.off }));
            }
            Right::Choice(v) => {
                let vx = rx - 26.0;
                let colour = if selected { WHITE } else { SOFT };
                let vw = crate::fui::measure(Face::Title, 24.0, &v);
                out.push(text(vx, y + 31.0, 24.0, Face::Title, Align::Right, colour, v));
                if selected {
                    out.push(text(rx, y + 31.0, 24.0, Face::Title, Align::Right, WHITE, ">"));
                    out.push(text(vx - vw - 14.0, y + 31.0, 24.0, Face::Title, Align::Right, WHITE, "<"));
                }
            }
            Right::Tune(v, changed, share) => {
                let colour = match (changed, selected) {
                    (_, true) => WHITE,
                    (true, false) => PINK,
                    (false, false) => SOFT,
                };
                let vx = rx - 26.0;
                out.push(text(vx, y + 31.0, 24.0, Face::Title, Align::Right, colour, v.clone()));
                if selected {
                    let vw = crate::fui::measure(Face::Title, 24.0, &v);
                    out.push(text(rx, y + 31.0, 24.0, Face::Title, Align::Right, WHITE, ">"));
                    out.push(text(vx - vw - 14.0, y + 31.0, 24.0, Face::Title, Align::Right, WHITE, "<"));
                }
                if share >= 0.0 {
                    meter(&mut out, x0 + 24.0, y + row_h - 7.0, w - 48.0, 3.0, share, if selected { WHITE } else { PINK });
                }
            }
        }
        y += row_h + gap;
    }
    // The question, in the screen's middle: a layer of its own, over the menu.
    let mut dialog = Vec::new();
    if let Some(p) = &m.prompt {
        // Wide enough for the hint after the two buttons, so it stays on one line.
        let pw = (w - 40.0).max(286.0 + crate::fui::measure(Face::Text, 18.0, t.prompt_hint) + 22.0).min(700.0);
        let lines = wrap(Face::Text, 21.0, pw - 44.0, &p.question);
        let ph = 136.0 + lines.len().saturating_sub(1) as f32 * 28.0;
        let (px, py) = (-pw / 2.0, -ph / 2.0);
        // Straight edges: the panel is a rectangle, so a slanted frame would look skewed around it.
        dialog.push(solid(px - 4.0, py - 4.0, pw + 8.0, ph + 8.0, 0.0, PINK_DEEP));
        dialog.push(panel(px, py, pw, ph, 0.0));
        for (i, line) in lines.iter().enumerate() {
            dialog.push(text(px + 22.0, py + 34.0 + i as f32 * 28.0, 21.0, Face::Text, Align::Left, WHITE, line.clone()));
        }
        let by = py + 58.0 + lines.len().saturating_sub(1) as f32 * 28.0;
        let mut bx = px + 22.0;
        for (label, on) in [(t.yes, p.yes), (t.no, !p.yes)] {
            let bw = 118.0;
            dialog.push(solid(bx, by, bw, 42.0, 8.0, if on { WHITE } else { with_alpha(WHITE, 0.10) }));
            dialog.push(text(bx + bw / 2.0, by + 28.0, 21.0, Face::Title, Align::Centre, if on { PINK_DEEP } else { SOFT }, label.to_owned()));
            bx += bw + 14.0;
        }
        dialog.push(text(bx, by + 28.0, 18.0, Face::Text, Align::Left, with_alpha(WHITE, 0.55), t.prompt_hint.to_owned()));
    }
    // The scroll bar, when the list is longer than shown.
    if n > VISIBLE {
        let (sx, sh) = (x0 + w + 18.0, y - gap - list_top);
        out.push(solid(sx, list_top, 4.0, sh, 0.0, TRACK));
        let th = (sh * VISIBLE as f32 / n as f32).max(24.0);
        let ty = list_top + (sh - th) * top as f32 / (n - VISIBLE) as f32;
        out.push(solid(sx, ty, 4.0, th, 0.0, PINK));
    }
    y += 10.0;
    // What the last action said.
    if let Some(note) = m.note.as_deref().filter(|n| !n.is_empty()) {
        let lines = wrap(Face::Text, 21.0, w - 44.0, note);
        let h = 16.0 + lines.len() as f32 * 26.0;
        out.push(panel(x0, y, w, h, 0.0));
        out.push(solid(x0, y, 6.0, h, 0.0, GREEN));
        for (i, line) in lines.iter().enumerate() {
            out.push(text(x0 + 22.0, y + 28.0 + i as f32 * 26.0, 21.0, Face::Text, Align::Left, SOFT, line.clone()));
        }
        y += h + 10.0;
    }
    // Whether the row under the cursor is one Left / Right steps, and what Enter does on it.
    let row = (!m.sounds).then(|| rows()[first + at].0);
    let on_tune = matches!(
        row,
        Some(Row::Power | Row::Top | Row::Handling(_) | Row::Wheels(_) | Row::Volume | Row::Cam | Row::Language)
    );
    let enter = match row {
        _ if m.sounds => t.act_pick,
        Some(Row::EngineSound) => t.act_open,
        Some(Row::Power | Row::Top | Row::Handling(_) | Row::Wheels(_) | Row::Volume | Row::Cam | Row::Language) => "",
        _ => t.act_select,
    };
    // The keys, a chip each; the row wraps onto the next line before the menu's right edge.
    let mut kx = x0;
    let mut ky = y + 6.0;
    let mut keys: Vec<(String, &str)> = vec![
        ("UP / DOWN".to_owned(), t.act_move),
        ("LEFT / RIGHT".to_owned(), if on_tune { t.act_adjust } else { t.act_page }),
    ];
    if !enter.is_empty() {
        keys.push(("ENTER".to_owned(), enter));
    }
    keys.push(("ESC / BKSP".to_owned(), t.act_back));
    if !m.sounds {
        keys.push(("R".to_owned(), t.act_reset));
    }
    keys.push((crate::input::toggle_name().to_owned(), t.act_hide));
    for (key, does) in &keys {
        if kx > x0 && kx + chip_width(key, does) > x0 + w {
            kx = x0;
            ky += 34.0;
        }
        kx = chip(&mut out, kx, ky, key, does);
    }
    crate::fui::show(Slot::Menu, Layer { anchor: [0.0, 0.0], scale: 1.0, items: out });
    if m.prompt.is_some() {
        crate::fui::show(Slot::Prompt, Layer { anchor: [0.5, 0.5], scale: 1.0, items: dialog });
    } else {
        crate::fui::hide(Slot::Prompt);
    }
}
