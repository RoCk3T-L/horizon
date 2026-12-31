//! The vehicle menu over the game, on the key `crate::input::toggle_key` reads (F4 unless
//! `HORIZON_MENU_KEY` names another): the tune of the car the player sits in -- engine power, top
//! speed, car volume, engine sound, cammed idle, handling, wheels and stance -- and the tunes saved per car
//! model.
//! Driven like the settings menu (F10): arrows or the d-pad / left stick, Enter or A, Escape or B; while
//! it is open the title gets no pad or keyboard input. The tune reaches the game in its script tick
//! (`crate::bench_route`). `HORIZON_VEH_MENU=0`: off.

#[cfg(feature = "debug")]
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
#[cfg(feature = "debug")]
static LOOKS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static LOOK_US: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static LOOK_WORST: AtomicU64 = AtomicU64::new(0);

/// Takes what the looks cost since the last take: (count, total µs, worst µs).
#[cfg(feature = "debug")]
pub fn take_look_cost() -> (u64, u64, u64) {
    (LOOKS.swap(0, Ordering::Relaxed), LOOK_US.swap(0, Ordering::Relaxed), LOOK_WORST.swap(0, Ordering::Relaxed))
}

/// A front / rear pair of rows under one heading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    General,
    Speedometer,
    Abs,
    Tcr,
    Lc,
    DriveGrip,
    TireGrip,
    Width,
    Camber,
    Track,
    RideHeight,
    Bump,
    Rebound,
    RollStiffness,
    SuspensionStiffness,
    Downforce,
    TravelUp,
    TravelDown,
    GearRatios,
    ShiftPoints,
    Steering,
    ShiftDelays,
}

/// A row of the top list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Group(Group),
    Power,
    Top,
    Handling(crate::horizon_tune::HRow),
    Wheels(crate::horizon_tune::WRow),
    Volume,
    EngineSound,
    Cam,
    PresetsOpen,
    PresetSave,
    Language,
    Speedometer,
    SpeedoOffsetX,
    SpeedoOffsetY,
    SpeedoSize,
    AbsEnabled,
    AbsBias,
    TcrEnabled,
    TcrSlip,
    TcrCut,
    LcEnabled,
    LcRpm,
}

/// The forward gears the car has, or 8 while its gearbox has not been read yet.
fn current_gears() -> usize {
    crate::bench_route::handling::stock()
        .map(|s| s.gears as usize)
        .filter(|&g| g > 0)
        .unwrap_or(8)
        .min(8)
}

/// The top list's rows, with the sections they start. The rows of gears the car does not have are left
/// out (a gearbox not read yet shows all eight until its count is known).
fn rows() -> Vec<(Row, Option<&'static str>)> {
    use crate::horizon_tune::{HRow as H, WRow as W};
    let gears = current_gears();
    let mut r = vec![
        (Row::Group(Group::General), Some("ENGINE")),
        (Row::Power, None),
        (Row::Top, None),
        (Row::Cam, None),
        (Row::Volume, None),
        (Row::EngineSound, None),
        // Drivetrain and transmission next to each other: both are the powertrain.
        (Row::Group(Group::General), Some("DRIVETRAIN")),
        (Row::Handling(H::DrivePreset), None),
        (Row::Handling(H::DriveBias), None),
        (Row::Handling(H::FrontCoupling), None),
        (Row::Handling(H::FrontPreload), None),
        (Row::Handling(H::FrontLock), None),
        (Row::Handling(H::FrontAxle), None),
        (Row::Group(Group::DriveGrip), None),
        (Row::Handling(H::DriveGripFront), None),
        (Row::Handling(H::DriveGripRear), None),
        (Row::Group(Group::ShiftDelays), Some("TRANSMISSION")),
        (Row::Handling(H::ShiftUp), None),
        (Row::Handling(H::ShiftDown), None),
        (Row::Group(Group::GearRatios), None),
        (Row::Handling(H::FinalDrive), None),
    ];
    for i in 0..gears {
        r.push((Row::Handling(H::Gear(i)), None));
    }
    r.push((Row::Group(Group::ShiftPoints), None));
    r.push((Row::Handling(H::ShiftPoint), None));
    r.extend([
        (Row::Group(Group::General), Some("TIRES")),
        (Row::Handling(H::TractionBias), None),
        (Row::Handling(H::LowSpeedTraction), None),
        (Row::Group(Group::TireGrip), None),
        (Row::Handling(H::GripFront), None),
        (Row::Handling(H::GripRear), None),
        (Row::Group(Group::Width), None),
        (Row::Wheels(W::WidthFront), None),
        (Row::Wheels(W::WidthRear), None),
        (Row::Group(Group::Steering), Some("ALIGNMENT")),
        (Row::Handling(H::Steer), None),
        (Row::Group(Group::Camber), None),
        (Row::Wheels(W::CamberFront), None),
        (Row::Wheels(W::CamberRear), None),
        (Row::Group(Group::Track), None),
        (Row::Wheels(W::TrackFront), None),
        (Row::Wheels(W::TrackRear), None),
        (Row::Group(Group::General), Some("CHASSIS")),
        (Row::Handling(H::Mass), None),
        (Row::Handling(H::ComLong), None),
        (Row::Handling(H::ComHeight), None),
        (Row::Handling(H::InertiaX), None),
        (Row::Handling(H::InertiaY), None),
        (Row::Handling(H::InertiaZ), None),
        (Row::Group(Group::RideHeight), Some("SUSPENSION")),
        (Row::Handling(H::HeightFront), None),
        (Row::Handling(H::HeightRear), None),
        (Row::Group(Group::TravelUp), None),
        (Row::Handling(H::TravelUpFront), None),
        (Row::Handling(H::TravelUpRear), None),
        (Row::Group(Group::TravelDown), None),
        (Row::Handling(H::TravelDownFront), None),
        (Row::Handling(H::TravelDownRear), None),
        (Row::Group(Group::Bump), None),
        (Row::Handling(H::BumpFront), None),
        (Row::Handling(H::BumpRear), None),
        (Row::Group(Group::Rebound), None),
        (Row::Handling(H::ReboundFront), None),
        (Row::Handling(H::ReboundRear), None),
        (Row::Group(Group::RollStiffness), None),
        (Row::Handling(H::SpringAFront), None),
        (Row::Handling(H::SpringARear), None),
        (Row::Group(Group::SuspensionStiffness), None),
        (Row::Handling(H::SpringBFront), None),
        (Row::Handling(H::SpringBRear), None),
        (Row::Group(Group::General), Some("AERO")),
        (Row::Handling(H::Drag), None),
        (Row::Group(Group::Downforce), None),
        (Row::Handling(H::DownforceFront), None),
        (Row::Handling(H::DownforceRear), None),
        (Row::Group(Group::General), Some("BRAKES")),
        (Row::Handling(H::Brake), None),
        (Row::Handling(H::BrakeBias), None),
        (Row::Handling(H::Handbrake), None),
        (Row::Group(Group::General), Some("PRESETS")),
        (Row::PresetsOpen, None),
        (Row::PresetSave, None),
        (Row::Group(Group::General), Some("SETTINGS")),
        (Row::Language, None),
        (Row::Group(Group::Speedometer), None),
        (Row::Speedometer, None),
        (Row::SpeedoOffsetX, None),
        (Row::SpeedoOffsetY, None),
        (Row::SpeedoSize, None),
        (Row::Group(Group::Abs), None),
        (Row::AbsEnabled, None),
        (Row::AbsBias, None),
        (Row::Group(Group::Tcr), None),
        (Row::TcrEnabled, None),
        (Row::TcrSlip, None),
        (Row::TcrCut, None),
        (Row::Group(Group::Lc), None),
        (Row::LcEnabled, None),
        (Row::LcRpm, None),
    ]);
    r
}

fn is_header(row: Row) -> bool {
    matches!(row, Row::Group(_))
}

fn group_name(g: Group) -> &'static str {
    let t = lang::t();
    match g {
        Group::General => t.group_general,
        Group::Speedometer => t.group_speedometer,
        Group::Abs => t.row_abs,
        Group::Tcr => t.row_tcr,
        Group::Lc => t.row_lc,
        Group::DriveGrip => t.h_drive_grip,
        Group::TireGrip => t.group_grip,
        Group::Width => t.w_width,
        Group::Camber => t.w_camber,
        Group::Track => t.w_track,
        Group::RideHeight => t.h_height,
        Group::Bump => t.h_bump,
        Group::Rebound => t.h_rebound,
        Group::RollStiffness => t.h_spring_a,
        Group::SuspensionStiffness => t.h_spring_b,
        Group::Downforce => t.h_downforce,
        Group::TravelUp => t.h_travel_up,
        Group::TravelDown => t.h_travel_down,
        Group::GearRatios => t.group_gears,
        Group::ShiftPoints => t.sec_shift_points,
        Group::Steering => t.group_steering,
        Group::ShiftDelays => t.group_shift_delays,
    }
}

/// The first selectable row in a section of `count` rows starting at `first`.
fn first_selectable(first: usize, count: usize) -> usize {
    let rows = rows();
    (0..count).find(|&k| !is_header(rows[first + k].0)).unwrap_or(0)
}

/// Moves `from` by `steps` selectable rows in `dir` (positive: down), wrapping, skipping headings.
fn seek_selectable(first: usize, count: usize, from: usize, dir: isize, steps: usize) -> usize {
    let rows = rows();
    if count == 0 {
        return 0;
    }
    let mut i = from.min(count - 1);
    if is_header(rows[first + i].0) {
        i = first_selectable(first, count);
    }
    for _ in 0..steps {
        for _ in 0..count {
            i = if dir >= 0 { (i + 1) % count } else { (i + count - 1) % count };
            if !is_header(rows[first + i].0) {
                break;
            }
        }
    }
    i
}

/// What the menu can show: the full list only when the player's car is read and tunable; otherwise a
/// single hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuState {
    NoCar,
    Loading,
    NotTunable,
    Ready,
}

fn menu_state() -> MenuState {
    if !crate::bench_route::in_vehicle() {
        return MenuState::NoCar;
    }
    if crate::bench_route::handling::ready() {
        MenuState::Ready
    } else if crate::bench_route::handling::failed() {
        MenuState::NotTunable
    } else {
        MenuState::Loading
    }
}

struct Menu {
    open: bool,
    /// What the last look showed: a change redraws the menu (hint to list, or back).
    state: MenuState,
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
    /// The preset list for the current car model is open.
    presets: bool,
    note: Option<String>,
    /// A question, a name or an action list waiting on an answer; while it is up, it takes every key.
    prompt: Option<Prompt>,
}

/// A dialog the menu puts over the list.
enum Prompt {
    /// A question before a step that cannot be taken back.
    Confirm { question: String, yes: bool, act: Act },
    /// A preset name being typed.
    Text { title: String, value: String, max: usize, act: Act },
    /// The actions a preset row offers.
    Actions { title: String, options: Vec<String>, selected: usize, act: Act },
}

/// What a prompt does once it is answered.
#[derive(Clone, Copy)]
enum Act {
    Reset,
    SavePreset,
    PresetMenu(usize),
    OverwritePreset(usize),
    RenamePreset(usize),
    DeletePreset(usize),
}

/// A key typed while a name is being entered; the hook pushes it, the menu's own poll takes it.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TextEvent {
    Char(char),
    Backspace,
    Enter,
    Escape,
}

static TEXT_EVENTS: std::sync::Mutex<Vec<TextEvent>> = std::sync::Mutex::new(Vec::new());

pub fn wants_text() -> bool {
    MENU.lock().map(|m| m.open && matches!(m.prompt, Some(Prompt::Text { .. }))).unwrap_or(false)
}

pub(crate) fn text_event(ev: TextEvent) {
    TEXT_EVENTS.lock().unwrap_or_else(|e| e.into_inner()).push(ev);
}

static MENU: std::sync::Mutex<Menu> = std::sync::Mutex::new(Menu {
    open: false,
    state: MenuState::NoCar,
    cursor: [0; 2],
    top: [0; 2],
    section: 0,
    held: 0,
    repeat: None,
    swallow: false,
    sounds: false,
    presets: false,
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
            m.sounds = false;
            m.presets = false;
            m.prompt = None;
            m.state = menu_state();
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
    // A car comes and goes, or its values finish loading: redraw the hint or the list at once.
    let state = menu_state();
    if state != m.state {
        m.state = state;
        m.repeat = None;
        if state != MenuState::Ready {
            m.prompt = None;
            m.sounds = false;
            m.presets = false;
            m.note = None;
        }
        show(&m);
    }
    if m.state != MenuState::Ready {
        // Only the hint is up: no row can be picked or stepped; the menu key or Back closes it.
        if pressed & BACK != 0 {
            close(&mut m);
        }
        return true;
    }
    // A dialog up takes every key: a question, a name being typed or a preset's actions.
    if m.prompt.is_some() {
        if handle_prompt(&mut m, pressed) {
            show(&m);
        }
        return true;
    }
    // R: the reset question, from wherever the cursor is (not over the sound or preset lists).
    if pressed & RESET != 0 && !m.sounds && !m.presets {
        m.note = None;
        m.prompt = Some(Prompt::Confirm {
            question: lang::t().reset_question.to_owned(),
            yes: false,
            act: Act::Reset,
        });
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

/// Handles the dialog that is up; true when it changed something to redraw.
fn handle_prompt(m: &mut Menu, pressed: u32) -> bool {
    let Some(prompt) = m.prompt.take() else { return false };
    match prompt {
        Prompt::Confirm { question, yes, act } => {
            if pressed & DIRECTIONS != 0 {
                m.prompt = Some(Prompt::Confirm { question, yes: !yes, act });
                return true;
            }
            if pressed & CONFIRM != 0 {
                confirm_act(m, act, yes);
                return true;
            }
            if pressed & BACK != 0 {
                confirm_act(m, act, false);
                return true;
            }
            m.prompt = Some(Prompt::Confirm { question, yes, act });
            false
        }
        Prompt::Text { title, mut value, max, act } => {
            let drained: Vec<TextEvent> = {
                let mut q = TEXT_EVENTS.lock().unwrap_or_else(|e| e.into_inner());
                q.drain(..).collect()
            };
            let mut changed = false;
            for ev in drained {
                match ev {
                    TextEvent::Char(c) => {
                        if value.chars().count() < max && crate::horizon_tune::preset_name_char(c) {
                            value.push(c);
                            changed = true;
                        }
                    }
                    TextEvent::Backspace => {
                        if value.pop().is_some() {
                            changed = true;
                        }
                    }
                    TextEvent::Escape => {
                        m.prompt = None;
                        return true;
                    }
                    TextEvent::Enter => {
                        let trimmed = value.trim();
                        if trimmed.is_empty() {
                            m.note = Some(lang::t().p.note_empty.to_owned());
                            m.prompt = Some(Prompt::Text { title, value, max, act });
                            return true;
                        }
                        let name = trimmed.to_owned();
                        text_act(m, act, &name);
                        return true;
                    }
                }
            }
            m.prompt = Some(Prompt::Text { title, value, max, act });
            changed
        }
        Prompt::Actions { title, options, mut selected, act } => {
            if pressed & (UP | DOWN) != 0 {
                let n = options.len().max(1);
                selected = if pressed & UP != 0 { (selected + n - 1) % n } else { (selected + 1) % n };
                m.prompt = Some(Prompt::Actions { title, options, selected, act });
                return true;
            }
            if pressed & BACK != 0 {
                m.prompt = None;
                return true;
            }
            if pressed & CONFIRM == 0 {
                m.prompt = Some(Prompt::Actions { title, options, selected, act });
                return false;
            }
            let Act::PresetMenu(index) = act else {
                m.prompt = None;
                return true;
            };
            let t = lang::t();
            let name = crate::horizon_tune::presets().get(index).map(|p| p.name.clone()).unwrap_or_default();
            match selected {
                0 => {
                    m.note = Some(match crate::horizon_tune::load_preset(index) {
                        Some(n) => fill(t.p.note_loaded, &[&n]),
                        None => t.note_unchanged.to_owned(),
                    });
                    m.prompt = None;
                }
                1 => {
                    m.prompt = Some(Prompt::Confirm {
                        question: fill(t.p.overwrite_confirm, &[&name]),
                        yes: false,
                        act: Act::OverwritePreset(index),
                    });
                }
                2 => ask_text(m, t.p.prompt_rename.to_owned(), name, Act::RenamePreset(index)),
                3 => {
                    m.prompt = Some(Prompt::Confirm {
                        question: fill(t.p.delete_confirm, &[&name]),
                        yes: false,
                        act: Act::DeletePreset(index),
                    });
                }
                _ => m.prompt = None,
            }
            true
        }
    }
}

fn ask_text(m: &mut Menu, title: String, value: String, act: Act) {
    TEXT_EVENTS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    m.prompt = Some(Prompt::Text { title, value, max: crate::horizon_tune::PRESET_NAME_MAX, act });
}

fn confirm_act(m: &mut Menu, act: Act, yes: bool) {
    let t = lang::t();
    m.note = Some(match (yes, act) {
        (true, Act::Reset) => {
            crate::horizon_tune::reset();
            t.note_reset.to_owned()
        }
        (true, Act::OverwritePreset(i)) => match crate::horizon_tune::overwrite_preset(i) {
            Some(n) => fill(t.p.note_overwritten, &[&n]),
            None => t.note_unchanged.to_owned(),
        },
        (true, Act::DeletePreset(i)) => match crate::horizon_tune::delete_preset(i) {
            Some(n) => {
                if m.presets {
                    let len = crate::horizon_tune::presets().len();
                    m.cursor[1] = m.cursor[1].min(len);
                }
                fill(t.p.note_deleted, &[&n])
            }
            None => t.note_unchanged.to_owned(),
        },
        _ => t.note_unchanged.to_owned(),
    });
}

fn text_act(m: &mut Menu, act: Act, name: &str) {
    let t = lang::t();
    m.note = Some(match act {
        Act::SavePreset => match crate::horizon_tune::save_preset(name) {
            Some(n) => {
                if m.presets {
                    let list = crate::horizon_tune::presets();
                    m.cursor[1] = list.iter().position(|p| p.name == n).unwrap_or(list.len().saturating_sub(1));
                }
                fill(t.p.note_saved, &[&n])
            }
            None => t.p.note_full.to_owned(),
        },
        Act::RenamePreset(i) => match crate::horizon_tune::rename_preset(i, name) {
            Some(n) => fill(t.p.note_renamed, &[&n]),
            None => t.note_unchanged.to_owned(),
        },
        _ => t.note_unchanged.to_owned(),
    });
}

fn close(m: &mut Menu) {
    m.open = false;
    m.repeat = None;
    m.swallow = true;
    m.prompt = None;
    m.sounds = false;
    m.presets = false;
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
        "SUSPENSION" => t.sec_suspension,
        "AERO" => t.sec_aero,
        "BRAKES" => t.sec_brakes,
        "TRANSMISSION" => t.sec_gearing,
        "PRESETS" => t.p.sec,
        _ => t.sec_settings,
    }
}

/// Rows of the list on the current level: the sound list's, or the current section's.
fn len(m: &Menu) -> usize {
    if m.sounds {
        return SOUNDS.len() + 1;
    }
    if m.presets {
        return crate::horizon_tune::presets().len() + 1;
    }
    sec(m).2
}

/// The sections the tuning list is read in (a section starts where a section name is), as (name, first
/// row, rows). Built from `rows`, so the gear rows the car does not have are left out.
fn sections() -> Vec<(&'static str, usize, usize)> {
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
}

/// The section on screen: its name, its first row, and how many rows it has.
fn sec(m: &Menu) -> (&'static str, usize, usize) {
    let s = sections();
    s[m.section.min(s.len() - 1)]
}

fn act_on(m: &mut Menu, act: u32) {
    // Page Up and Page Down: the section before, the one after; the cursor starts at its top.
    if !m.sounds && !m.presets && act & (SECTION_NEXT | SECTION_PREV) != 0 {
        let n = sections().len();
        m.section = if act & SECTION_PREV != 0 { (m.section + n - 1) % n } else { (m.section + 1) % n };
        let (_, first, count) = sec(m);
        m.cursor[0] = first_selectable(first, count);
        m.top[0] = 0;
        return;
    }
    let list_screen = m.sounds || m.presets;
    let level = usize::from(list_screen);
    let n = len(m);
    if n == 0 {
        return;
    }
    let (_, first, _) = sec(m);
    let mut at = m.cursor[level].min(n - 1);
    if !list_screen && is_header(rows()[first + at].0) {
        at = first_selectable(first, n);
    }
    let row = (!list_screen).then(|| rows()[first + at].0);
    // Left / Right on the language row switch it, in place.
    if row == Some(Row::Language) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::set_language(lang::cycle(act & RIGHT != 0));
        return;
    }
    if row == Some(Row::Speedometer) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_speedometer(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::SpeedoOffsetX) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_speedo_offset_x(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::SpeedoOffsetY) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_speedo_offset_y(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::SpeedoSize) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_speedo_size(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::AbsEnabled) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::set_abs_enabled(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::AbsBias) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_abs_bias(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::TcrEnabled) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::set_tcr_enabled(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::TcrSlip) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_tcr_slip(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::TcrCut) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_tcr_cut(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::LcEnabled) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::set_lc_enabled(act & RIGHT != 0);
        return;
    }
    if row == Some(Row::LcRpm) && act & (LEFT | RIGHT) != 0 {
        crate::horizon_tune::step_lc_rpm(act & RIGHT != 0);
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
    let to = if list_screen {
        if act & UP != 0 {
            if at == 0 { n - 1 } else { at - 1 }
        } else if act & DOWN != 0 {
            if at + 1 >= n { 0 } else { at + 1 }
        } else if act & LEFT != 0 {
            at.saturating_sub(page)
        } else if act & RIGHT != 0 {
            (at + page).min(n - 1)
        } else {
            at
        }
    } else if act & UP != 0 {
        seek_selectable(first, n, at, -1, 1)
    } else if act & DOWN != 0 {
        seek_selectable(first, n, at, 1, 1)
    } else if act & LEFT != 0 {
        seek_selectable(first, n, at, -1, page)
    } else if act & RIGHT != 0 {
        seek_selectable(first, n, at, 1, page)
    } else {
        at
    };
    m.cursor[level] = to;
    if to < m.top[level] {
        m.top[level] = to;
    } else if to >= m.top[level] + VISIBLE {
        m.top[level] = to + 1 - VISIBLE;
    }
    // Keep the group heading right above the selected row in view (the General heading of a section,
    // for one): landing on a section's first row must not leave its heading scrolled off the top.
    if !list_screen && to > 0 && is_header(rows()[first + to - 1].0) && m.top[level] > to - 1 {
        m.top[level] = to - 1;
    }
    if act & BACK != 0 {
        if list_screen {
            m.sounds = false;
            m.presets = false;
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
    if m.presets {
        let presets = tune::presets();
        if at >= presets.len() {
            ask_text(m, lang::t().p.prompt_save.to_owned(), tune::next_preset_name(), Act::SavePreset);
        } else {
            let t = lang::t();
            m.prompt = Some(Prompt::Actions {
                title: presets[at].name.clone(),
                options: vec![
                    t.p.load.to_owned(),
                    t.p.overwrite.to_owned(),
                    t.p.rename.to_owned(),
                    t.p.delete.to_owned(),
                    t.p.cancel.to_owned(),
                ],
                selected: 0,
                act: Act::PresetMenu(at),
            });
        }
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
        Some(Row::PresetsOpen) => {
            m.presets = true;
            m.sounds = false;
            m.cursor[1] = 0;
            m.top[1] = 0;
        }
        Some(Row::PresetSave) => {
            ask_text(m, lang::t().p.prompt_save.to_owned(), tune::next_preset_name(), Act::SavePreset);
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
        Row::Group(_) => (String::new(), Right::None),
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
        Row::PresetsOpen => (t.p.row_open.to_owned(), Right::Value(tune::preset_row_text())),
        Row::PresetSave => (t.p.row_save.to_owned(), Right::None),
        Row::Language => (t.row_language.to_owned(), Right::Choice(lang::native_name(lang::lang()).to_owned())),
        Row::Speedometer => (
            t.row_speedometer.to_owned(),
            Right::Choice(
                match crate::speedo::style() {
                    crate::speedo::Style::Analogue => t.speedo_analogue,
                    crate::speedo::Style::Digital => t.speedo_digital,
                    crate::speedo::Style::Off => t.speedo_off,
                }
                .to_owned(),
            ),
        ),
        Row::SpeedoOffsetX => {
            let v = crate::speedo::offset_x();
            (
                t.row_speedo_offset_x.to_owned(),
                Right::Tune(
                    signed(v),
                    v != 0,
                    share(v as f32, crate::speedo::OFFSET_X_MIN as f32, crate::speedo::OFFSET_X_MAX as f32),
                ),
            )
        }
        Row::SpeedoOffsetY => {
            let v = crate::speedo::offset_y();
            (
                t.row_speedo_offset_y.to_owned(),
                Right::Tune(
                    signed(v),
                    v != 0,
                    share(v as f32, crate::speedo::OFFSET_Y_MIN as f32, crate::speedo::OFFSET_Y_MAX as f32),
                ),
            )
        }
        Row::SpeedoSize => {
            let pct = crate::speedo::size_percent();
            (
                t.row_speedo_size.to_owned(),
                Right::Tune(
                    format!("{pct}%"),
                    pct != 100,
                    share(pct as f32, crate::speedo::SIZE_MIN as f32, crate::speedo::SIZE_MAX as f32),
                ),
            )
        }
        Row::AbsEnabled => (t.row_enable.to_owned(), Right::Switch(crate::bench_route::assists::abs_enabled())),
        Row::AbsBias => {
            let (text, changed, share) = tune::abs_bias_text();
            (t.h_abs_bias.to_owned(), Right::Tune(text, changed, share))
        }
        Row::TcrEnabled => (t.row_enable.to_owned(), Right::Switch(crate::bench_route::assists::tcr_enabled())),
        Row::TcrSlip => {
            use crate::bench_route::assists as a;
            let pct = a::tcr_slip_percent();
            (
                t.row_tcr_slip.to_owned(),
                Right::Tune(
                    format!("{pct}%"),
                    pct != a::TCR_SLIP_DEFAULT,
                    share(pct as f32, a::TCR_SLIP_MIN as f32, a::TCR_SLIP_MAX as f32),
                ),
            )
        }
        Row::TcrCut => {
            use crate::bench_route::assists as a;
            let pct = a::tcr_cut_percent();
            (
                t.row_tcr_cut.to_owned(),
                Right::Tune(
                    format!("{pct}%"),
                    pct != a::TCR_CUT_DEFAULT,
                    share(pct as f32, a::TCR_CUT_MIN as f32, a::TCR_CUT_MAX as f32),
                ),
            )
        }
        Row::LcEnabled => (t.row_enable.to_owned(), Right::Switch(crate::bench_route::assists::lc_enabled())),
        Row::LcRpm => {
            use crate::bench_route::assists as a;
            let pct = a::lc_rpm_percent();
            (
                t.row_lc_rpm.to_owned(),
                Right::Tune(
                    format!("{pct}%"),
                    pct != a::LC_RPM_DEFAULT,
                    share(pct as f32, a::LC_RPM_MIN as f32, a::LC_RPM_MAX as f32),
                ),
            )
        }
    }
}

/// A signed offset as the menu shows it ("0", "-120", "+24").
fn signed(v: i32) -> String {
    if v > 0 { format!("+{v}") } else { v.to_string() }
}

/// A value's place between `lo` and `hi`, as a tune row's bar shows it.
fn share(v: f32, lo: f32, hi: f32) -> f32 {
    if hi > lo { ((v - lo) / (hi - lo)).clamp(0.0, 1.0) } else { 0.0 }
}

/// The menu's look: a racing game's garage list (`crate::fui`, `crate::fstyle`). Timed: it runs on the
/// present thread for every key repeat, so its cost is the menu's own smoothness.
fn show(m: &Menu) {
    #[cfg(feature = "debug")]
    let at = std::time::Instant::now();
    look(m);
    #[cfg(feature = "debug")]
    {
        let took = at.elapsed().as_micros() as u64;
        LOOKS.fetch_add(1, Ordering::Relaxed);
        LOOK_US.fetch_add(took, Ordering::Relaxed);
        LOOK_WORST.fetch_max(took, Ordering::Relaxed);
    }
}

fn look(m: &Menu) {
    use crate::fstyle::*;
    use crate::fui::{Align, Face, Layer, Slot};
    // Reads the saved tunes first, and with them the language picked last time, before any word.
    let setup = crate::horizon_tune::setup();
    let t = lang::t();
    // No tunable car yet (or its values are still loading): a single hint, not the full list.
    let state = menu_state();
    if state != MenuState::Ready {
        let (x0, w) = (110.0f32, 640.0f32);
        let mut out = Vec::with_capacity(16);
        out.push(shaded(0.0, 0.0, x0 + w + 110.0, 1080.0, -160.0, [0.0, 0.0, 0.02, 0.55], [0.0, 0.0, 0.02, 0.40]));
        let hint = match state {
            MenuState::NoCar => t.get_in_a_car,
            MenuState::NotTunable => t.not_tunable,
            _ => t.loading,
        };
        let lines = wrap(Face::Title, 28.0, w - 60.0, hint);
        let ph = 74.0 + lines.len() as f32 * 36.0;
        let py = 540.0 - ph / 2.0;
        out.push(panel(x0, py, w, ph, 0.0));
        out.push(solid(x0, py, 6.0, ph, 0.0, PINK));
        for (i, line) in lines.iter().enumerate() {
            out.push(text(x0 + w / 2.0, py + 52.0 + i as f32 * 36.0, 28.0, Face::Title, Align::Centre, WHITE, line.clone()));
        }
        crate::fui::show(Slot::Menu, Layer { anchor: [0.0, 0.0], scale: 1.0, offset: [0.0, 0.0], items: out });
        crate::fui::hide(Slot::Prompt);
        return;
    }
    let list_screen = m.sounds || m.presets;
    let level = usize::from(list_screen);
    let n = len(m);
    let at = m.cursor[level].min(n.saturating_sub(1));
    let top = m.top[level].min(n.saturating_sub(1));
    let (x0, w) = (110.0f32, 640.0f32);
    let mut out = Vec::with_capacity(360);
    // A dark wash behind it, its right edge slanted.
    out.push(shaded(0.0, 0.0, x0 + w + 110.0, 1080.0, -160.0, [0.0, 0.0, 0.02, 0.55], [0.0, 0.0, 0.02, 0.40]));
    // The heading: where, the title with its pink mark, the count.
    let (sec_name, first, _) = sec(m);
    let row = (!list_screen).then(|| rows()[first + at].0);
    let crumb = if m.sounds {
        format!("HORIZON  /  {}", t.crumb_sound)
    } else if m.presets {
        format!("HORIZON  /  {}  /  {}", t.crumb_tune, t.p.sec)
    } else {
        format!("HORIZON  /  {}  /  {}", t.crumb_tune, section_name(sec_name))
    };
    out.push(text(x0 + 2.0, 104.0, 21.0, Face::Title, Align::Left, PINK, crumb));
    out.push(solid(x0, 118.0, 12.0, 58.0, 10.0, PINK));
    let title = if m.sounds {
        t.engine_sound
    } else if m.presets {
        t.p.sec
    } else {
        t.tune
    }
    .to_owned();
    shadowed(&mut out, x0 + 30.0, 170.0, 68.0, Face::Title, Align::Left, WHITE, &title);
    let (pos, total) = if list_screen {
        (at + 1, n)
    } else {
        let rows = rows();
        let selectable = |k: &usize| !is_header(rows[first + k].0);
        ((0..=at).filter(selectable).count(), (0..n).filter(selectable).count())
    };
    out.push(text(x0 + w, 170.0, 28.0, Face::Title, Align::Right, DIM, format!("{pos} / {total}")));
    // The sections, a tab each, as a tuning screen's: Tab moves between them, and the strip scrolls when
    // they do not all fit.
    let mut list_top = 196.0f32;
    if !list_screen {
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
    let presets = if m.presets { crate::horizon_tune::presets() } else { Vec::new() };
    if m.presets && presets.is_empty() {
        out.push(text(x0 + 24.0, y + 26.0, 22.0, Face::Text, Align::Left, DIM, t.p.empty.to_owned()));
        y += 34.0;
    }
    for k in top..(top + VISIBLE).min(n) {
        let selected = k == at;
        let (label, right) = if m.sounds {
            match k.checked_sub(1) {
                None => (t.sound_row_stock.to_owned(), Right::Switch(setup.engine.is_none())),
                Some(s) => (SOUNDS[s].0.to_owned(), if setup.engine == Some(SOUNDS[s].1) { Right::Switch(true) } else { Right::None }),
            }
        } else if m.presets {
            match presets.get(k) {
                Some(p) => (p.name.clone(), if p.loaded { Right::Value(t.p.loaded.to_owned()) } else { Right::None }),
                None => (t.p.save_row.to_owned(), Right::None),
            }
        } else {
            let i = first + k;
            let row = rows()[i].0;
            if let Row::Group(g) = row {
                out.push(shaded(x0, y, w, row_h, 0.0, with_alpha(WHITE, 0.14), with_alpha(WHITE, 0.06)));
                out.push(solid(x0, y, 5.0, row_h, 0.0, PINK));
                out.push(text(x0 + 24.0, y + 31.0, 24.0, Face::Title, Align::Left, WHITE, group_name(g)));
                y += row_h + gap;
                continue;
            }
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
    if !list_screen && sec_name == "TRANSMISSION" {
        let highlight = match row {
            Some(Row::Handling(crate::horizon_tune::HRow::Gear(i))) => Some(i),
            _ => None,
        };
        let top_mph = crate::bench_route::vehicle_top_speed()
            .map(|v| v * 2.236_936 + setup.top_add as f32)
            .or_else(|| (setup.top_add > 0).then_some(setup.top_add as f32));
        crate::chart::draw(
            &mut out,
            820.0,
            400.0,
            440.0,
            360.0,
            &setup,
            crate::bench_route::handling::stock(),
            top_mph,
            highlight,
            t.group_gears,
            t.na,
        );
        crate::chart::draw_power(
            &mut out,
            1276.0,
            400.0,
            440.0,
            360.0,
            crate::bench_route::handling::stock(),
            crate::horizon_tune::power_scale(&setup),
            t.group_power,
            t.na,
        );
    }
    // The dialog, in the screen's middle: a layer of its own, over the menu.
    let mut dialog = Vec::new();
    if let Some(p) = &m.prompt {
        match p {
            Prompt::Confirm { question, yes, .. } => {
                // Wide enough for the hint after the two buttons, so it stays on one line.
                let pw = (w - 40.0).max(286.0 + crate::fui::measure(Face::Text, 18.0, t.prompt_hint) + 22.0).min(700.0);
                let lines = wrap(Face::Text, 21.0, pw - 44.0, question);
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
                for (label, on) in [(t.yes, *yes), (t.no, !*yes)] {
                    let bw = 118.0;
                    dialog.push(solid(bx, by, bw, 42.0, 8.0, if on { WHITE } else { with_alpha(WHITE, 0.10) }));
                    dialog.push(text(bx + bw / 2.0, by + 28.0, 21.0, Face::Title, Align::Centre, if on { PINK_DEEP } else { SOFT }, label.to_owned()));
                    bx += bw + 14.0;
                }
                dialog.push(text(bx, by + 28.0, 18.0, Face::Text, Align::Left, with_alpha(WHITE, 0.55), t.prompt_hint.to_owned()));
            }
            Prompt::Text { title, value, max, .. } => {
                let pw = 560.0f32;
                let lines = wrap(Face::Text, 18.0, pw - 44.0, t.p.prompt_text_hint);
                let ph = 168.0 + lines.len().saturating_sub(1) as f32 * 24.0;
                let (px, py) = (-pw / 2.0, -ph / 2.0);
                dialog.push(solid(px - 4.0, py - 4.0, pw + 8.0, ph + 8.0, 0.0, PINK_DEEP));
                dialog.push(panel(px, py, pw, ph, 0.0));
                dialog.push(text(px + 22.0, py + 34.0, 22.0, Face::Title, Align::Left, WHITE, title.clone()));
                let (bx, by, bw, bh) = (px + 22.0, py + 50.0, pw - 44.0, 48.0);
                dialog.push(solid(bx, by, bw, bh, 6.0, with_alpha(WHITE, 0.10)));
                dialog.push(solid(bx, by, 4.0, bh, 0.0, PINK));
                dialog.push(text(bx + 14.0, by + 31.0, 24.0, Face::Title, Align::Left, WHITE, format!("{value}_")));
                dialog.push(text(bx + bw - 12.0, by + 31.0, 18.0, Face::Text, Align::Right, DIM, format!("{}/{}", value.chars().count(), max)));
                for (i, line) in lines.iter().enumerate() {
                    dialog.push(text(px + 22.0, by + bh + 26.0 + i as f32 * 24.0, 18.0, Face::Text, Align::Left, with_alpha(WHITE, 0.55), line.clone()));
                }
            }
            Prompt::Actions { title, options, selected, .. } => {
                let pw = 440.0f32;
                let ph = 92.0 + options.len() as f32 * 40.0 + 36.0;
                let (px, py) = (-pw / 2.0, -ph / 2.0);
                dialog.push(solid(px - 4.0, py - 4.0, pw + 8.0, ph + 8.0, 0.0, PINK_DEEP));
                dialog.push(panel(px, py, pw, ph, 0.0));
                dialog.push(text(px + 22.0, py + 34.0, 22.0, Face::Title, Align::Left, WHITE, title.clone()));
                let mut oy = py + 52.0;
                for (i, option) in options.iter().enumerate() {
                    let on = i == *selected;
                    if on {
                        dialog.push(solid(px + 16.0, oy, pw - 32.0, 34.0, 6.0, WHITE));
                    }
                    dialog.push(text(px + 30.0, oy + 25.0, 21.0, Face::Text, Align::Left, if on { PINK_DEEP } else { SOFT }, option.clone()));
                    oy += 40.0;
                }
                dialog.push(text(px + 22.0, py + ph - 18.0, 17.0, Face::Text, Align::Left, with_alpha(WHITE, 0.55), t.p.prompt_action_hint.to_owned()));
            }
        }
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
    let on_tune = !list_screen
        && matches!(
            row,
            Some(
                Row::Power
                | Row::Top
                | Row::Handling(_)
                | Row::Wheels(_)
                | Row::Volume
                | Row::Cam
                | Row::Language
                | Row::Speedometer
                | Row::SpeedoOffsetX
                | Row::SpeedoOffsetY
                | Row::SpeedoSize
                | Row::AbsEnabled
                | Row::AbsBias
                | Row::TcrEnabled
                | Row::TcrSlip
                | Row::TcrCut
                | Row::LcEnabled
                | Row::LcRpm,
            )
        );
    let enter = if m.sounds {
        t.act_pick
    } else if m.presets {
        if at < crate::horizon_tune::presets().len() { t.act_select } else { t.act_open }
    } else {
        match row {
            Some(Row::EngineSound | Row::PresetsOpen | Row::PresetSave) => t.act_open,
            Some(
                Row::Power
                | Row::Top
                | Row::Handling(_)
                | Row::Wheels(_)
                | Row::Volume
                | Row::Cam
                | Row::Language
                | Row::Speedometer
                | Row::SpeedoOffsetX
                | Row::SpeedoOffsetY
                | Row::SpeedoSize
                | Row::AbsEnabled
                | Row::AbsBias
                | Row::TcrEnabled
                | Row::TcrSlip
                | Row::TcrCut
                | Row::LcEnabled
                | Row::LcRpm,
            ) => "",
            _ => t.act_select,
        }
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
    if !list_screen {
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
    crate::fui::show(Slot::Menu, Layer { anchor: [0.0, 0.0], scale: 1.0, offset: [0.0, 0.0], items: out });
    if m.prompt.is_some() {
        crate::fui::show(Slot::Prompt, Layer { anchor: [0.5, 0.5], scale: 1.0, offset: [0.0, 0.0], items: dialog });
    } else {
        crate::fui::hide(Slot::Prompt);
    }
}
