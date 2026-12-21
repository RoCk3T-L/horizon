//! The menu's action bits, as the layer's settings menu (`larp_hle::settings`) numbers them.

pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
/// Tab, and Shift+Tab: the tuning screen's section on to the next, or back to the one before.
pub const SECTION_NEXT: u32 = 0x100;
pub const SECTION_PREV: u32 = 0x200;
