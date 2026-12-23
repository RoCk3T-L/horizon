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

pub const WHEEL_WIDTH: usize = 5;
pub const SUSPENSION: usize = 6;

/// The kinds shown, with the game's category hashes (one or more: a car has some of them).
pub const KINDS: [(&str, &[u32]); 7] = [
    ("Front camber", &[0xf75a_745a, 0x2210_2152]),
    ("Rear camber", &[0x96c9_2330]),
    ("Front wheel spacing", &[0x4533_1854, 0x2709_d15c]),
    ("Rear wheel spacing", &[0x7c20_a488]),
    ("Rim offset", &[0x6132_676b, 0x53c7_22e4, 0x3db9_8196]),
    ("Wheel width", &[0xaff3_4718, 0x5b3d_6626, 0x3e67_c803]),
    ("Suspension", &[0xe6de_018f, 0x5dab_d1fe, 0xd2ba_6a19]),
];

/// What the game's tyre width items measured on the car, in metres, the narrowest first.
const WIDTH_SIZES: [(u32, f32); 16] = [
    (0x235d_0ae3, 0.09),
    (0x32a1_a998, 0.12),
    (0x2470_0d35, 0.15),
    (0x4e27_60a3, 0.18),
    (0xfbbd_bbd1, 0.21),
    (0xed3e_1ed2, 0.24),
    (0x8436_fb70, 0.30),
    (0x51f9_96f6, 0.33),
    (0x088a_841d, 0.36),
    (0x2646_bf95, 0.39),
    (0x2d5d_4dc2, 0.42),
    (0x3b22_e94d, 0.45),
    (0xd1c3_168b, 0.48),
    (0xdf49_b198, 0.51),
    (0xf66b_dfdc, 0.54),
    (0x3e52_6e60, 0.57),
];

/// What the game's suspension items measured on the car, in metres, the lowest first.
const HEIGHT_SIZES: [(u32, f32); 60] = [
    (0x3606_1667, -0.30),
    (0x1030_49d4, -0.29),
    (0x01e6_ad41, -0.28),
    (0xc725_b7bc, -0.27),
    (0x204d_6a0e, -0.26),
    (0xe85b_7a27, -0.25),
    (0xda9c_deaa, -0.24),
    (0x7c2c_21ca, -0.23),
    (0x6d6a_8447, -0.22),
    (0x355b_942e, -0.21),
    (0x8fb5_48dc, -0.20),
    (0x4c77_3c35, -0.19),
    (0x3ab9_98ba, -0.18),
    (0x28eb_751e, -0.17),
    (0x1732_d1ad, -0.16),
    (0x8602_af4b, -0.15),
    (0x73b7_0ab4, -0.14),
    (0x6a7e_7843, -0.13),
    (0x502a_439b, -0.12),
    (0x5d36_de10, -0.11),
    (0x6d06_7daf, -0.10),
    (0xe46b_eb24, -0.09),
    (0xb6a2_0f91, -0.08),
    (0x0944_b4cd, -0.07),
    (0xd32f_48ab, -0.06),
    (0x2e33_7eaa, -0.05),
    (0xf865_130e, -0.04),
    (0x31c2_05c7, -0.03),
    (0x1bf8_da35, -0.02),
    (0x5aac_579b, -0.01),
    (0xa43d_c78e, 0.01),
    (0x96b2_ac78, 0.02),
    (0x87d1_0eb5, 0.03),
    (0x6a52_d3b9, 0.04),
    (0x203b_4013, 0.05),
    (0x3710_6dbd, 0.06),
    (0x4bef_977b, 0.07),
    (0x5a7a_3490, 0.08),
    (0xdf85_3ea8, 0.09),
    (0x7561_54f6, 0.10),
    (0x270f_b850, 0.11),
    (0x1ae6_1ffd, 0.12),
    (0xbcb9_63a5, 0.13),
    (0xae72_c718, 0.14),
    (0x602d_2a8e, 0.15),
    (0x51ef_8e13, 0.16),
    (0xed21_c475, 0.17),
    (0xa0dd_2bf1, 0.18),
    (0x92a3_8f7e, 0.19),
    (0x5c91_2476, 0.20),
    (0xb7e8_db30, 0.21),
    (0x5aa0_20a0, 0.22),
    (0x513e_0ddc, 0.23),
    (0x7efd_e95b, 0.24),
    (0xf5a5_d6a5, 0.25),
    (0xa49b_3495, 0.26),
    (0x960c_9778, 0.27),
    (0xc418_738f, 0.28),
    (0xddff_275c, 0.29),
    (0x5971_80f7, 0.30),
];

/// What an item of `kind` measures, from the measurements above; an item not measured keeps its place
/// after the measured ones.
fn size(kind: usize, item: u32) -> f32 {
    let table: &[(u32, f32)] = match kind {
        WHEEL_WIDTH => &WIDTH_SIZES,
        SUSPENSION => &HEIGHT_SIZES,
        _ => return 0.0,
    };
    table.iter().find(|&&(id, _)| id == item).map_or(f32::INFINITY, |&(_, size)| size)
}

/// What the menu sees: per kind, the items the car can take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub items: [Vec<u32>; 7],
}

struct State {
    car: Option<Entity>,
    /// The model key the items were read for: a car's items are its model's, not the instance's.
    model: u64,
    offer: Offer,
    /// What is on, per kind (by HORIZON).
    on: [Option<u32>; 7],
    /// What the menu asks, per kind.
    want: [Option<u32>; 7],
}

static STATE: Mutex<State> = Mutex::new(State {
    car: None,
    model: 0,
    offer: Offer { items: [const { Vec::new() }; 7] },
    on: [None; 7],
    want: [None; 7],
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

/// The row's ramp: stock first, then the car's items by measured size, the smallest first.
pub fn entries(kind: usize) -> Vec<Option<u32>> {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut items = st.offer.items[kind].clone();
    if items.is_empty() {
        return Vec::new();
    }
    items.sort_by(|&a, &b| size(kind, a).total_cmp(&size(kind, b)));
    std::iter::once(None).chain(items.into_iter().map(Some)).collect()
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
    use super::{HEIGHT_SIZES, WIDTH_SIZES, next_entry, size};
    use super::{SUSPENSION, WHEEL_WIDTH};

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
        assert!(WIDTH_SIZES.windows(2).all(|pair| pair[0].1 < pair[1].1));
        assert!(HEIGHT_SIZES.windows(2).all(|pair| pair[0].1 < pair[1].1));
        // Stock is not in either table, so it stays the first place of the ramp.
        assert!(size(WHEEL_WIDTH, 0x235d_0ae3) < size(WHEEL_WIDTH, 0x3e52_6e60));
        assert!(size(SUSPENSION, 0x3606_1667) < size(SUSPENSION, 0x5971_80f7));
        assert_eq!(size(WHEEL_WIDTH, 0x0000_0001), f32::INFINITY);
    }
}

/// Asks for all kinds at once (a saved tune).
pub fn set_all(want: [Option<u32>; 7]) {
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
        st.on = [None; 7];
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
