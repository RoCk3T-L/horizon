//! Manual 6's power reading (`larp_hle::manual_gearbox::power`), which the tune's horsepower row reads.
//!
//! Manual 6 is not part of this mod: the reading comes from its gearbox hook, so without it the row
//! shows a multiplier of the car's own power instead of horsepower (the same fallback the layer uses
//! before a stock reading has settled).

pub fn power() -> Option<(f32, f32)> {
    None
}
