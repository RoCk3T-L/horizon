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

/// What the menu sees: per kind, the items the car can take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub items: [Vec<u32>; 7],
}

struct State {
    car: Option<Entity>,
    offer: Offer,
    /// What is on, per kind (by HORIZON).
    on: [Option<u32>; 7],
    /// What the menu asks, per kind.
    want: [Option<u32>; 7],
}

static STATE: Mutex<State> = Mutex::new(State {
    car: None,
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
        st.car = Some(v);
        st.offer = offer;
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
    }
}
