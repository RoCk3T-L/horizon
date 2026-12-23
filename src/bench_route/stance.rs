//! HORIZON stance: the player's car's own wheel and suspension parts from the game's customisation (the
//! camber, wheel spacing, rim offset, wheel width and suspension items the car can take), one picked per
//! kind or none (stock). The items come from the game's list for the car (`veh_get_items_for_category`,
//! as Menyoo (MIT) reads them) and go on with the game's own add / remove (`veh_add_mod_item_native`).
//! Runs in the game's script tick.

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use super::{BASE, Entity, guarded, guarded3, readable};

const GET_ITEMS: usize = 0x381_7190;
const ADD_ITEM: usize = 0x4ab_e000;
const REMOVE_ITEM: usize = 0x4aa_5360;
const HEAP_FREE: usize = 0x4d9_c130;

pub const WHEEL_WIDTH_FRONT: usize = 5;
pub const WHEEL_WIDTH_REAR: usize = 6;
pub const SUSPENSION: usize = 7;

/// The kinds shown, with the game's category hashes (one or more: a car has some of them).
pub const KINDS: [(&str, &[u32]); 8] = [
    ("Front camber", &[0xf75a_745a, 0x2210_2152]),
    ("Rear camber", &[0x96c9_2330]),
    ("Front wheel spacing", &[0x4533_1854, 0x2709_d15c]),
    ("Rear wheel spacing", &[0x7c20_a488]),
    ("Rim offset", &[0x6132_676b, 0x53c7_22e4, 0x3db9_8196]),
    // A car without the per-axle width slot falls back to the all-wheels one.
    ("Wheel width (front)", &[0x5b3d_6626, 0xaff3_4718]),
    ("Wheel width (rear)", &[0x3e67_c803, 0xaff3_4718]),
    ("Suspension", &[0xe6de_018f, 0x5dab_d1fe, 0xd2ba_6a19]),
];

/// What the game's wheel width slots offered, in slot order (metres): the 16 measured positions.
const WIDTH_SLOT_SIZES: [f32; 16] = [
    0.30, 0.33, 0.36, 0.24, 0.21, 0.18, 0.39, 0.42, 0.45, 0.48, 0.51, 0.54, 0.57, 0.15, 0.12, 0.09,
];

/// The 60 ride-height slot measurements in slot order: -0.01..-0.30, then +0.01..+0.30 m.
fn height_slot_size(index: usize) -> f32 {
    if index < 30 { -((index + 1) as f32) * 0.01 } else { ((index - 29) as f32) * 0.01 }
}

/// The order the game's own slot list ranks items in, from the measured position sizes: the same slot
/// layout the single before-split rows had (16 widths, 60 heights), so the split width rows keep that ramp.
fn slot_order(kind: usize, len: usize) -> Option<Vec<usize>> {
    let mut order: Vec<usize> = (0..len).collect();
    match kind {
        WHEEL_WIDTH_FRONT | WHEEL_WIDTH_REAR if len == WIDTH_SLOT_SIZES.len() => {
            order.sort_by(|&a, &b| WIDTH_SLOT_SIZES[a].total_cmp(&WIDTH_SLOT_SIZES[b]).then(a.cmp(&b)));
        }
        SUSPENSION if len == 60 => {
            order.sort_by(|&a, &b| height_slot_size(a).total_cmp(&height_slot_size(b)).then(a.cmp(&b)));
        }
        _ => return None,
    }
    Some(order)
}

/// What the menu sees: per kind, the items the car can take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub items: [Vec<u32>; 8],
}

struct State {
    car: Option<Entity>,
    /// The model key the items were read for: a car's items are its model's, not the instance's.
    model: u64,
    offer: Offer,
    /// What is on, per kind (by HORIZON).
    on: [Option<u32>; 8],
    /// What the menu asks, per kind.
    want: [Option<u32>; 8],
}

static STATE: Mutex<State> = Mutex::new(State {
    car: None,
    model: 0,
    offer: Offer { items: [const { Vec::new() }; 8] },
    on: [None; 8],
    want: [None; 8],
});

fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

fn rd<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: checked readable for its size first.
    readable(at, std::mem::size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

/// The items of category `cat` for the car with entity id `id`.
fn items(id: u32, cat: u32) -> Vec<u32> {
    #[repr(C)]
    struct AtArray {
        cap: u32,
        count: u32,
        data: u64,
    }
    let mut arr = Box::new(AtArray { cap: 0, count: 0, data: 0 });
    // SAFETY: the game's function (entity id, category, array out), under the guard; `arr` lives across.
    if unsafe { guarded3(base() + GET_ITEMS, id as usize, cat as usize, &mut *arr as *mut AtArray as usize) }.is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let n = arr.count.min(arr.cap).min(256);
    if arr.data > 0x10000 {
        for i in 0..u64::from(n) {
            match rd::<u32>(arr.data + i * 4) {
                Some(v) => out.push(v),
                None => break,
            }
        }
        // SAFETY: the game's heap free on the array's storage it made.
        let _ = unsafe { guarded(base() + HEAP_FREE, arr.data as usize, 0) };
    }
    out
}

/// The row's ramp: stock first, then the car's items in the measured slot order, the smallest first.
pub fn entries(kind: usize) -> Vec<Option<u32>> {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let items = st.offer.items[kind].clone();
    if items.is_empty() {
        return Vec::new();
    }
    let order = match slot_order(kind, items.len()) {
        Some(order) => order.into_iter().map(|i| items[i]).collect(),
        None => items,
    };
    std::iter::once(None).chain(order.into_iter().map(Some)).collect()
}

fn next_entry(ramp: &[Option<u32>], current: Option<u32>, up: bool) -> Option<u32> {
    let Some(at) = ramp.iter().position(|&entry| entry == current) else {
        // A saved item the car no longer offers is taken as stock.
        return if up { ramp.iter().copied().flatten().next() } else { None };
    };
    let next = if up { (at + 1).min(ramp.len().saturating_sub(1)) } else { at.saturating_sub(1) };
    ramp.get(next).copied().flatten()
}

/// The next item in the menu's ramp: stock at the left end, then the items by size.
pub fn step(kind: usize, current: Option<u32>, up: bool) -> Option<u32> {
    next_entry(&entries(kind), current, up)
}

#[cfg(test)]
mod tests {
    use super::{SUSPENSION, WHEEL_WIDTH_FRONT, next_entry, slot_order};

    #[test]
    fn stock_is_the_left_end_and_the_items_go_up_by_size() {
        let ramp = [None, Some(10), Some(20), Some(30)];
        assert_eq!(next_entry(&ramp, None, true), Some(10));
        assert_eq!(next_entry(&ramp, None, false), None);
        assert_eq!(next_entry(&ramp, Some(10), false), None);
        assert_eq!(next_entry(&ramp, Some(10), true), Some(20));
        assert_eq!(next_entry(&ramp, Some(30), true), Some(30));
        // A saved item the car no longer offers is taken as stock.
        assert_eq!(next_entry(&ramp, Some(99), true), Some(10));
        assert_eq!(next_entry(&ramp, Some(99), false), None);
        assert_eq!(next_entry(&[], None, true), None);
    }

    #[test]
    fn the_measurements_rank_narrow_before_wide_and_low_before_high() {
        let w = slot_order(WHEEL_WIDTH_FRONT, 16).unwrap();
        assert_eq!(w, vec![15, 14, 13, 5, 4, 3, 0, 1, 2, 6, 7, 8, 9, 10, 11, 12]);
        let h = slot_order(SUSPENSION, 60).unwrap();
        assert_eq!(h.first().copied(), Some(29));
        assert_eq!(h.get(29).copied(), Some(0));
        assert_eq!(h.get(30).copied(), Some(30));
        assert_eq!(h.last().copied(), Some(59));
        assert!(slot_order(WHEEL_WIDTH_FRONT, 7).is_none());
    }
}

/// Asks for all kinds at once (a saved tune).
pub fn set_all(want: [Option<u32>; 8]) {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).want = want;
}

/// From the idle look with the player in `v` (four times a second at most).
pub(super) fn tick(v: Entity) {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed().as_millis() < 250) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if st.car != Some(v) {
        let Some(ptr) = super::handling::vehicle_ptr(v) else { return };
        let Some(id) = rd::<u32>(ptr + 0x9c) else { return };
        // Another car of a model whose items are known needs no queries (each is one of the game's own
        // calls): the same model offers the same parts.
        let model = super::call(super::GET_ENTITY_MODEL, &[v.0[0], v.0[1]]).map_or(0, |r| r[0]);
        if model == 0 || model != st.model {
            let mut offer = Offer::default();
            for (k, (_, cats)) in KINDS.iter().enumerate() {
                for &cat in *cats {
                    let got = items(id, cat);
                    if !got.is_empty() {
                        offer.items[k] = got;
                        break;
                    }
                }
            }
            tracing::info!(counts = ?offer.items.iter().map(Vec::len).collect::<Vec<_>>(), "horizon stance: the car's parts");
            st.model = model;
            st.offer = offer;
        }
        st.car = Some(v);
        // A new car carries its own parts: what HORIZON put on is put on this one too.
        st.on = [None; 8];
    }
    for k in 0..KINDS.len() {
        let (on, want) = (st.on[k], st.want[k]);
        if on == want || want.is_some_and(|w| !st.offer.items[k].contains(&w)) {
            continue;
        }
        let handle = Box::new(v.0);
        if let Some(old) = on {
            // SAFETY: the game's remove (handle, item) under the guard; `handle` lives across.
            let _ = unsafe { guarded(base() + REMOVE_ITEM, handle.as_ptr() as usize, old as usize) };
        }
        if let Some(new) = want {
            // SAFETY: the game's add (handle, item) under the guard.
            let r = unsafe { guarded(base() + ADD_ITEM, handle.as_ptr() as usize, new as usize) };
            tracing::info!(kind = KINDS[k].0, item = format!("{new:#010x}"), ok = r.is_ok(), "horizon stance: part on");
        }
        st.on[k] = want;
        if k == SUSPENSION {
            // The game moves the body only when it next looks at the car's place on the ground; ask it to
            // now, or the body stands still while the wheels float or dig in until the car is driven.
            let _ = super::call(super::SET_VEHICLE_ON_GROUND_PROPERLY, &[v.0[0], v.0[1], 0, 0, 0]);
        }
    }
}
