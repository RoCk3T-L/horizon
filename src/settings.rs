//! The menu's action bits, as the layer's settings menu (`larp_hle::settings`) numbers them.

pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
/// Page Down, and Page Up: the tuning screen's section on to the next, or back to the one before.
pub const SECTION_NEXT: u32 = 0x100;
pub const SECTION_PREV: u32 = 0x200;
/// R: the reset question, asked from wherever the cursor is.
pub const RESET: u32 = 0x400;
