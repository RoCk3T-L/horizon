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
pub const HEIGHT_FRONT: usize = 7;
pub const HEIGHT_REAR: usize = 8;

/// The kinds shown, with the game's category hashes (one or more: a car has some of them).
pub const KINDS: [(&str, &[u32]); 9] = [
    ("Front camber", &[0xf75a_745a, 0x2210_2152]),
    ("Rear camber", &[0x96c9_2330]),
    ("Front wheel spacing", &[0x4533_1854, 0x2709_d15c]),
    ("Rear wheel spacing", &[0x7c20_a488]),
    ("Rim offset", &[0x6132_676b, 0x53c7_22e4, 0x3db9_8196]),
    // A car without the per-axle width slot falls back to the all-wheels one.
    ("Wheel width (front)", &[0x5b3d_6626, 0xaff3_4718]),
    ("Wheel width (rear)", &[0x3e67_c803, 0xaff3_4718]),
    ("Height (front)", &[0x5dab_d1fe]),
    ("Height (rear)", &[0xd2ba_6a19]),
];

/// What the game's wheel width slots offered, in slot order (metres): the 16 measured positions.
const WIDTH_SLOT_SIZES: [f32; 16] = [
    0.30, 0.33, 0.36, 0.24, 0.21, 0.18, 0.39, 0.42, 0.45, 0.48, 0.51, 0.54, 0.57, 0.15, 0.12, 0.09,
];

/// The 60 ride-height slot measurements in slot order: -0.01..-0.30, then +0.01..+0.30 m.
fn height_slot_size(index: usize) -> f32 {
    if index < 30 { -((index + 1) as f32) * 0.01 } else { ((index - 29) as f32) * 0.01 }
}

/// The old merged height slot (`0xE6DE018F`, all four wheels) items, by height in metres: what an old
/// save or a car from the old build may still carry, migrated to the split front / rear rows.
const MERGED_HEIGHT_ITEMS: [(u32, f32); 60] = [
    (0x36061667, -0.30),
    (0x103049d4, -0.29),
    (0x01e6ad41, -0.28),
    (0xc725b7bc, -0.27),
    (0x204d6a0e, -0.26),
    (0xe85b7a27, -0.25),
    (0xda9cdeaa, -0.24),
    (0x7c2c21ca, -0.23),
    (0x6d6a8447, -0.22),
    (0x355b942e, -0.21),
    (0x8fb548dc, -0.20),
    (0x4c773c35, -0.19),
    (0x3ab998ba, -0.18),
    (0x28eb751e, -0.17),
    (0x1732d1ad, -0.16),
    (0x8602af4b, -0.15),
    (0x73b70ab4, -0.14),
    (0x6a7e7843, -0.13),
    (0x502a439b, -0.12),
    (0x5d36de10, -0.11),
    (0x6d067daf, -0.10),
    (0xe46beb24, -0.09),
    (0xb6a20f91, -0.08),
    (0x0944b4cd, -0.07),
    (0xd32f48ab, -0.06),
    (0x2e337eaa, -0.05),
    (0xf865130e, -0.04),
    (0x31c205c7, -0.03),
    (0x1bf8da35, -0.02),
    (0x5aac579b, -0.01),
    (0xa43dc78e, 0.01),
    (0x96b2ac78, 0.02),
    (0x87d10eb5, 0.03),
    (0x6a52d3b9, 0.04),
    (0x203b4013, 0.05),
    (0x37106dbd, 0.06),
    (0x4bef977b, 0.07),
    (0x5a7a3490, 0.08),
    (0xdf853ea8, 0.09),
    (0x756154f6, 0.10),
    (0x270fb850, 0.11),
    (0x1ae61ffd, 0.12),
    (0xbcb963a5, 0.13),
    (0xae72c718, 0.14),
    (0x602d2a8e, 0.15),
    (0x51ef8e13, 0.16),
    (0xed21c475, 0.17),
    (0xa0dd2bf1, 0.18),
    (0x92a38f7e, 0.19),
    (0x5c912476, 0.20),
    (0xb7e8db30, 0.21),
    (0x5aa020a0, 0.22),
    (0x513e0ddc, 0.23),
    (0x7efde95b, 0.24),
    (0xf5a5d6a5, 0.25),
    (0xa49b3495, 0.26),
    (0x960c9778, 0.27),
    (0xc418738f, 0.28),
    (0xddff275c, 0.29),
    (0x597180f7, 0.30),
];

/// The stock `fSuspensionRaise` of each model, front then rear, metres (from `vehiclehandling.zmt`,
/// resolved through its base records). A residual between the current raise and this, once the split
/// rows' own heights are taken out, is an old merged-slot height item still on the car.
const STOCK_RAISE: [(u64, f32, f32); 245] = [
    (0x006fb8715d528cae, 0.0000, 0.0000),
    (0x01707a893e970344, 0.0000, 0.0000),
    (0x01a1ae9ab2380f78, 0.0000, 0.0000),
    (0x036fe6fd0a3959a0, 0.0000, 0.0000),
    (0x047f7e807b407545, 0.0000, 0.0000),
    (0x0664e3ecef2012c2, 0.0000, 0.0000),
    (0x071f190f26c024cc, 0.0000, 0.0000),
    (0x074c429dde950bc5, 0.0000, 0.0000),
    (0x08b52b6b0c6d8f2c, 0.0100, 0.0100),
    (0x096412be222f408b, 0.0000, 0.0000),
    (0x0969e976d376e60b, 0.0000, 0.0000),
    (0x0bb9fdefc4bde3db, 0.0000, 0.0000),
    (0x10880fec5b245c35, 0.0000, 0.0000),
    (0x109c27150483cb0f, 0.0000, 0.0000),
    (0x10b562dec1e138aa, 0.0400, 0.0400),
    (0x10d323d555ac74db, 0.0000, 0.0000),
    (0x1226efafee3cce80, 0.0000, 0.0000),
    (0x15a062e3fd993486, 0.0000, 0.0000),
    (0x17cbd2686317a450, 0.0200, 0.0200),
    (0x17e47fd641c94862, 0.0200, 0.0200),
    (0x1a57dbc37e9f7092, 0.0100, 0.0100),
    (0x1ae7fb9402b19c09, 0.0000, 0.0000),
    (0x1b71d2901009eb57, 0.0000, 0.0000),
    (0x1d8b67fc5923e749, 0.0000, 0.0000),
    (0x1e24e10baa8f013a, 0.0000, 0.0000),
    (0x1e4c5b339626c217, 0.0000, 0.0000),
    (0x218ed6596df2b209, 0.0000, 0.0000),
    (0x21d5061307a28edc, 0.0000, 0.0000),
    (0x233129ad7f008ccf, 0.0200, 0.0200),
    (0x2334ad44ed971ff4, 0.0200, 0.0200),
    (0x23c17ee8ed35894a, 0.0050, 0.0050),
    (0x2559ba9e0e35b891, 0.0400, 0.0400),
    (0x263bed25be0a4afa, 0.0000, 0.0000),
    (0x27169b29eb40b641, 0.0000, 0.0000),
    (0x2c2aed8cdc208c27, 0.0300, 0.0300),
    (0x2e0b7176d1978a5c, 0.0000, 0.0000),
    (0x2e5f37f8732e594f, 0.0000, 0.0000),
    (0x2e6077a8514a5f6c, 0.0000, 0.0000),
    (0x2f81c06cc0a606b0, 0.0000, 0.0000),
    (0x30034415462a23e1, 0.0000, 0.0000),
    (0x303fce14bf767611, 0.0000, 0.0000),
    (0x321b763d05866bad, 0.0000, 0.0000),
    (0x334a71c4c0f2e29e, 0.0150, 0.0150),
    (0x36a5593334cf0b3a, 0.0000, 0.0000),
    (0x370be17e0b6b7ed5, 0.0100, 0.0100),
    (0x37bbc46694970469, 0.0000, 0.0000),
    (0x384976e3228fb145, 0.0200, 0.0200),
    (0x3907b800d6180fb1, 0.0000, 0.0000),
    (0x3b0670bea7102573, 0.0200, 0.0200),
    (0x3cbd42c50f146e14, 0.0000, 0.0000),
    (0x3d45e1e69ec09232, 0.0000, 0.0000),
    (0x3d4c96a3b2bd14fe, 0.0000, 0.0000),
    (0x3e06c57806fdecd2, 0.0000, 0.0000),
    (0x3e6c5cf47eb6609d, 0.0000, 0.0000),
    (0x3f0d910b190db6fc, 0.0000, 0.0000),
    (0x3ff96578a9e94cce, 0.0100, 0.0100),
    (0x40992ee4e6b8203d, 0.0100, 0.0100),
    (0x4491dd0c59ff2889, 0.0000, 0.0000),
    (0x45f41128d3e3cce2, 0.0000, 0.0000),
    (0x460ae9e4bc7992d1, 0.0150, 0.0150),
    (0x475005fa83394e3e, 0.0000, 0.0000),
    (0x482842f930e9cb85, 0.0000, 0.0000),
    (0x4892be1f9e76de37, 0.0150, 0.0150),
    (0x48ae8b3ad2bcf538, 0.0000, 0.0000),
    (0x4956e53afb9ae09a, 0.0000, 0.0000),
    (0x4987c27afc041e6d, 0.0000, 0.0000),
    (0x49bcb0cd2d5cee43, 0.0000, 0.0000),
    (0x4a107770fe63d53a, 0.0100, 0.0100),
    (0x4b07db8965f39ab4, 0.0000, 0.0000),
    (0x4b82320cc5293143, 0.0000, 0.0000),
    (0x4baa0f622bbab2ad, 0.0000, 0.0000),
    (0x4c4015feb328af2c, 0.0200, 0.0200),
    (0x4d2a4f546914f0a4, 0.0000, 0.0000),
    (0x4d7d198c1208432d, 0.0200, 0.0200),
    (0x4f0a932de35a0e73, 0.0000, 0.0000),
    (0x4f973e5e23201eb3, 0.0000, 0.0000),
    (0x502184dcceadec47, 0.0000, 0.0000),
    (0x503d4b6178ed53ff, 0.0000, 0.0000),
    (0x51fe21298ab08763, 0.0000, 0.0000),
    (0x524ee43f28963650, 0.0000, 0.0000),
    (0x53a3f4ae497e0c3b, 0.0000, 0.0000),
    (0x541613f9417c82ba, 0.0000, 0.0000),
    (0x585d8e38d55ed8b4, 0.0000, 0.0000),
    (0x58fc7079f9a30aba, 0.0000, 0.0000),
    (0x590d9a862b150f3b, 0.0000, 0.0000),
    (0x5c47104599aa0b25, 0.0050, 0.0050),
    (0x5cc62112f58b4e42, 0.0000, 0.0000),
    (0x5e5e5958d4ad69d2, 0.0000, 0.0000),
    (0x5e9e7a5f19dc7a1a, 0.0000, 0.0000),
    (0x6034e585c058fd02, 0.0000, 0.0000),
    (0x606b327520962239, 0.0000, 0.0000),
    (0x61e7a0a5901b7f5c, 0.0000, 0.0000),
    (0x64c00b97dcd65192, 0.0000, 0.0000),
    (0x67a1cbfe0addfd54, 0.0000, 0.0000),
    (0x684a6b97b6b0ac27, 0.0000, 0.0000),
    (0x6b51dde796318472, 0.0000, 0.0000),
    (0x6c0088be0b1440a1, 0.0000, 0.0000),
    (0x6ca96923a869ba29, 0.0000, 0.0000),
    (0x6d2e53bdc0867be1, 0.0000, 0.0000),
    (0x72373068d9e0599e, 0.0300, 0.0300),
    (0x72439f02ba1a9ac3, 0.0000, 0.0000),
    (0x7261f9eaa39b720e, 0.0000, 0.0000),
    (0x72b512241f9bb986, 0.0000, 0.0000),
    (0x72d7bf7ed381ca0c, 0.0000, 0.0000),
    (0x736d06980a834213, 0.0000, 0.0000),
    (0x785d0aefe4dfabbb, 0.0000, 0.0000),
    (0x78bde0055076a5de, 0.0000, 0.0000),
    (0x7b4e1d9f1cb85552, 0.0000, 0.0000),
    (0x7bc49229355a3150, 0.0000, 0.0000),
    (0x7d26acdbd3bcb481, 0.0000, 0.0000),
    (0x7d409a35dad5745b, 0.0200, 0.0200),
    (0x7f6580222551992e, 0.0000, 0.0000),
    (0x80e3e11fe143afd4, 0.0000, 0.0000),
    (0x812159b63354bdf5, 0.0000, 0.0000),
    (0x813b4b530e463889, 0.0000, 0.0000),
    (0x81641535832fbd74, 0.0000, 0.0000),
    (0x81c17fd1616d25f4, 0.0100, 0.0100),
    (0x82626dc593d0a997, 0.0000, 0.0000),
    (0x82db2b6c2c21a79a, 0.0000, 0.0000),
    (0x833f7939ecb6a4e3, 0.0000, 0.0000),
    (0x879e06ecbd2569e2, 0.0100, 0.0100),
    (0x87b4c6dc5b0f23ae, 0.0000, 0.0000),
    (0x87b6c9b709dd0b2f, 0.0000, 0.0000),
    (0x8970c692a0dae75c, 0.0000, 0.0000),
    (0x89a0fb6c8537830e, 0.0000, 0.0000),
    (0x8ab3b730a31fa764, 0.0000, 0.0000),
    (0x8be72b3190f3264e, 0.0000, 0.0000),
    (0x8db3b5e206eaca67, 0.0200, 0.0200),
    (0x8ea8fc103c513f9a, 0.0000, 0.0000),
    (0x8fdcf2bd589c7ca0, 0.0000, 0.0000),
    (0x8fff5e427eb5b1ce, 0.0000, 0.0000),
    (0x910b1f8191b0be04, 0.0100, 0.0100),
    (0x9132b1fa6b156c7c, 0.0000, 0.0000),
    (0x94a0ad092c470c9d, 0.0000, 0.0000),
    (0x964e35f77d2e6f77, 0.0000, 0.0000),
    (0x9694ffec76339500, 0.0000, 0.0000),
    (0x96ced66c211414ed, 0.0100, 0.0100),
    (0x96e180fbd7265f71, 0.0000, 0.0000),
    (0x96f79e5e3405b7e9, 0.0000, 0.0000),
    (0x973e6181f0d879dd, 0.0100, 0.0100),
    (0x98616824b640027a, 0.0100, 0.0100),
    (0x98df87f7f6f8963d, 0.0100, 0.0100),
    (0x9e726dffc8d22dec, 0.0000, 0.0000),
    (0x9f174535f0776a5b, 0.0000, 0.0000),
    (0xa01897a6cc17886a, 0.0000, 0.0000),
    (0xa10bb1f7eda7d841, 0.0000, 0.0000),
    (0xa12d0adfb58e0bc1, 0.0000, 0.0000),
    (0xa2d98d0bff75babb, 0.0000, 0.0000),
    (0xa31effe428b7274c, 0.0000, 0.0000),
    (0xa44599a225b944ee, 0.0000, 0.0000),
    (0xa4e829b7e368ef47, 0.0000, 0.0000),
    (0xa50f1e0137dd851f, 0.0000, 0.0000),
    (0xa63baa8e11cbbcff, 0.0000, 0.0000),
    (0xa6476a758597b199, 0.0200, 0.0200),
    (0xa71a14de62abc578, 0.0000, 0.0000),
    (0xa7f6af9f0637077c, 0.0000, 0.0000),
    (0xa8e5b3b75595f855, 0.0000, 0.0000),
    (0xa8f68ce7e46e0d83, 0.0300, 0.0300),
    (0xab50f48174204e80, 0.0000, 0.0000),
    (0xab82b7e169e2278e, 0.0000, 0.0000),
    (0xab8a9425d879b1c4, 0.0000, 0.0000),
    (0xabc6a0af403d7b74, 0.0000, 0.0000),
    (0xac66da55bed1eb5f, 0.0100, 0.0100),
    (0xae4c6db4025ab2fe, 0.0000, 0.0000),
    (0xaebbe86dff3fac68, -0.0000, -0.0000),
    (0xafb9906d03f76a66, 0.0000, 0.0000),
    (0xafbe251620daf34d, 0.0000, 0.0000),
    (0xb0be6e84d970fc62, 0.0000, 0.0000),
    (0xb1aabbe379e6c06b, 0.0000, 0.0000),
    (0xb30f87fe30ca5ac0, 0.0200, 0.0200),
    (0xb59ffda014cf5c1a, 0.0150, 0.0150),
    (0xb6d4dcd1e5accbe0, 0.0000, 0.0000),
    (0xb8a9409bd69c586c, 0.0000, 0.0000),
    (0xb961de72c18edf77, 0.0000, 0.0000),
    (0xb9b9435df4f32ce5, 0.0000, 0.0000),
    (0xbbe573f0b7da49a8, 0.0000, 0.0000),
    (0xbcaf15c845737bdd, 0.0100, 0.0100),
    (0xbd6121ad56729dc4, 0.0000, 0.0000),
    (0xbf0a70c52349c98f, 0.0400, 0.0400),
    (0xbfb1b6cf400d352a, 0.0000, 0.0000),
    (0xc38702a78b32861b, 0.0000, 0.0000),
    (0xc4b9356855245200, 0.0000, 0.0000),
    (0xc5101d817a676095, 0.0000, 0.0000),
    (0xc5dfeb180225a12a, 0.0000, 0.0000),
    (0xc63881012176a9d4, 0.0000, 0.0000),
    (0xc6886898e7aae4af, 0.0000, 0.0000),
    (0xc7d11853c8f8ddbd, 0.0000, 0.0000),
    (0xc90b5928e300da7f, 0.0000, 0.0000),
    (0xc9b18cf6b7ccf553, 0.0100, 0.0100),
    (0xcad62db35e82d608, 0.0050, 0.0050),
    (0xcece28cc3ed61d3e, 0.0000, 0.0000),
    (0xd13c87879edbae35, 0.0000, 0.0000),
    (0xd15b07ba93b816bd, 0.0000, 0.0000),
    (0xd1ac77f0e14dbc67, 0.0000, 0.0000),
    (0xd3a19cece719c563, 0.0200, 0.0200),
    (0xd71b36a1bd18a62c, 0.0350, 0.0350),
    (0xd8ad81c94214c243, 0.0100, 0.0100),
    (0xd955dff62d34d472, 0.0200, 0.0200),
    (0xd97cb42a0c5cc67d, 0.0000, 0.0000),
    (0xd9b8ece077b55d68, 0.0000, 0.0000),
    (0xd9dfb2a33dcc6cd0, 0.0000, 0.0000),
    (0xda58f0e6efc40711, 0.0100, 0.0100),
    (0xdb8cb92a4cba3353, 0.0000, 0.0000),
    (0xddaeb6deb3f0cbda, 0.0000, 0.0000),
    (0xddef8843112b2f92, 0.0000, 0.0000),
    (0xdfedafe6af0544ca, 0.0250, 0.0250),
    (0xe083106878133705, 0.0000, 0.0000),
    (0xe0e74980beb45423, 0.0000, 0.0000),
    (0xe10ec77986103679, 0.0100, 0.0100),
    (0xe1548070616d0eaa, -0.0000, -0.0000),
    (0xe2db600c92ac9f01, 0.0000, 0.0000),
    (0xe335f1738a073feb, 0.0000, 0.0000),
    (0xe35f4c932b2e9c3f, 0.0100, 0.0100),
    (0xe37cf089bdafe9f0, 0.0000, 0.0000),
    (0xe5735c4129014981, 0.0000, 0.0000),
    (0xe629c6719a92536f, 0.0000, 0.0000),
    (0xe72c86983fef4c16, 0.0100, 0.0100),
    (0xe9c20f736c4eca84, 0.0000, 0.0000),
    (0xeaa63c6e490a96d5, 0.0000, 0.0000),
    (0xeaaf21f38026627d, 0.0000, 0.0000),
    (0xebfc100021ce01e2, 0.0150, 0.0150),
    (0xeebae6ad3830e800, 0.0000, 0.0000),
    (0xef09b242b682b9a9, 0.0200, 0.0200),
    (0xefa16c1fc306c197, 0.0000, 0.0000),
    (0xefbde46d13a6e565, 0.0200, 0.0200),
    (0xf061c09618df81f2, 0.0000, 0.0000),
    (0xf1f7ff01f23fe089, 0.0000, 0.0000),
    (0xf2126b1fe8e6e83c, 0.0200, 0.0200),
    (0xf213540d1a44a7f7, 0.0000, 0.0000),
    (0xf2ae22b4ff884488, 0.0000, 0.0000),
    (0xf3482f1c2bba4f6f, 0.0000, 0.0000),
    (0xf5ccdb992ca0bfd0, 0.0000, 0.0000),
    (0xf6a2671db763f034, 0.0100, 0.0100),
    (0xf72d33977c9e3bbb, 0.0000, 0.0000),
    (0xf859babfba9680c7, 0.0000, 0.0000),
    (0xf9c61f0e90752bed, 0.0000, 0.0000),
    (0xfbe64412fd712ce6, 0.0000, 0.0000),
    (0xfc18bb001eeeab2f, 0.0100, 0.0100),
    (0xfc18ef4cce88602d, 0.0000, 0.0000),
    (0xfd47a5ec186f2e11, 0.0000, 0.0000),
    (0xfd51227d82adb62f, 0.0000, 0.0000),
    (0xfd7543f31248ca3a, 0.0000, 0.0000),
    (0xfd9fb6022cd2e727, -0.0000, -0.0000),
    (0xfda9bea1d416f987, 0.0000, 0.0000),
    (0xfdf0d712cd97f52c, 0.0000, 0.0000),
];

/// The width change of the game's wheel-width parts, metres (the `width` value of each item of the front,
/// rear and all-wheels width slots, from the vehicle part catalogue). Sorted by item id; an item not here
/// has no width value known.
const WIDTH_DELTAS: [(u32, f32); 77] = [
    (0x02416386, -0.06),
    (0x088a841d, 0.09),
    (0x0e971588, 0.15),
    (0x0fa377d3, 0.01),
    (0x195727e4, 0.3),
    (0x1b001d9b, -0.04),
    (0x1b70dccf, 0.03),
    (0x1c65b125, 0.18),
    (0x1fad9e5e, -0.09),
    (0x235d0ae3, -0.18),
    (0x24700d35, -0.12),
    (0x262ada65, 1.0),
    (0x2646bf95, 0.12),
    (0x2d5d4dc2, 0.15),
    (0x2de83ad3, -0.12),
    (0x32a1a998, -0.15),
    (0x3b115525, -0.15),
    (0x3b22e94d, 0.18),
    (0x3d310782, 1.0),
    (0x3e526e60, 0.3),
    (0x4002785e, 0.12),
    (0x452d9003, 0.03),
    (0x4749fb02, 0.01),
    (0x497f8107, -0.04),
    (0x4e2760a3, -0.09),
    (0x509d79be, 0.05),
    (0x51f996f6, 0.06),
    (0x544b1504, 0.04),
    (0x554616f6, 0.02),
    (0x570a8d17, -0.18),
    (0x579434d0, 0.02),
    (0x58bc89f8, 0.06),
    (0x5ec3e593, 0.6),
    (0x61f4b057, 0.05),
    (0x62efb249, 0.03),
    (0x718ccab3, -0.06),
    (0x71a9cfc1, 0.06),
    (0x7646da95, -0.03),
    (0x764949cd, 0.03),
    (0x7d8c00c3, 0.05),
    (0x8436fb70, 0.03),
    (0x8439f67b, -0.06),
    (0x8521f1dd, -0.05),
    (0x8e9d9597, 0.24),
    (0x8f68a47c, 0.04),
    (0x92eb93de, -0.05),
    (0x989c98d2, -0.03),
    (0xa2d7cb56, 0.01),
    (0xa49fa679, 0.06),
    (0xae52c43e, -0.02),
    (0xb3de6d67, 0.06),
    (0xb6ef00fc, 0.4),
    (0xbb23644d, -0.02),
    (0xbd656263, -0.01),
    (0xc9a30148, -0.01),
    (0xcca266ec, 1.0),
    (0xcebdccbb, -0.04),
    (0xd188dcfb, 0.6),
    (0xd1c3168b, 0.21),
    (0xd5bfa3da, 0.27),
    (0xde4b6bd6, -0.03),
    (0xdf49b198, 0.24),
    (0xe28c1da5, 0.04),
    (0xe2dd7fa4, 0.4),
    (0xea3de799, 0.6),
    (0xebbe3009, 0.03),
    (0xec3a87b4, -0.06),
    (0xed3e1ed2, -0.03),
    (0xf3359592, -0.02),
    (0xf5881305, 0.4),
    (0xf64b4b9a, -0.03),
    (0xf66bdfdc, 0.27),
    (0xf8e36a21, 0.21),
    (0xf9cd22d9, -0.05),
    (0xfbbdbbd1, -0.06),
    (0xfd78d37e, 0.02),
    (0xfe04593d, 0.09),
];

/// The width change (metres) of a wheel-width item, when the part catalogue gave one.
pub fn width_delta(item: u32) -> Option<f32> {
    WIDTH_DELTAS.binary_search_by_key(&item, |&(key, _)| key).ok().map(|i| WIDTH_DELTAS[i].1)
}

/// The order the game's own slot list ranks items in, from the measured position sizes: the same slot
/// layout the single before-split rows had (16 widths, 60 heights), so the split width rows keep that ramp.
fn slot_order(kind: usize, len: usize) -> Option<Vec<usize>> {
    let mut order: Vec<usize> = (0..len).collect();
    match kind {
        WHEEL_WIDTH_FRONT | WHEEL_WIDTH_REAR if len == WIDTH_SLOT_SIZES.len() => {
            order.sort_by(|&a, &b| WIDTH_SLOT_SIZES[a].total_cmp(&WIDTH_SLOT_SIZES[b]).then(a.cmp(&b)));
        }
        HEIGHT_FRONT | HEIGHT_REAR if len == 60 => {
            order.sort_by(|&a, &b| height_slot_size(a).total_cmp(&height_slot_size(b)).then(a.cmp(&b)));
        }
        _ => return None,
    }
    Some(order)
}

fn merged_height(item: u32) -> Option<f32> {
    MERGED_HEIGHT_ITEMS.iter().find(|&&(id, _)| id == item).map(|&(_, h)| h)
}

fn merged_item_for_height(h: f32) -> Option<u32> {
    MERGED_HEIGHT_ITEMS.iter().find(|&&(_, x)| (x - h).abs() < 0.005).map(|&(id, _)| id)
}

fn stock_raise(model: u64) -> Option<[f32; 2]> {
    STOCK_RAISE.binary_search_by_key(&model, |&(m, _, _)| m).ok().map(|i| [STOCK_RAISE[i].1, STOCK_RAISE[i].2])
}

/// The height a split row's item stands for, from its place in the game's list.
fn height_of_offer(st: &State, kind: usize, item: Option<u32>) -> Option<f32> {
    let item = item?;
    let items = &st.offer.items[kind];
    if items.len() != 60 {
        return None;
    }
    items.iter().position(|&x| x == item).map(height_slot_size)
}

/// The split item for a height, from its place in the game's list.
fn item_for_height(st: &State, kind: usize, h: f32) -> Option<u32> {
    let items = &st.offer.items[kind];
    if items.len() != 60 {
        return None;
    }
    let (at, err) = (0..items.len())
        .map(|i| (i, (height_slot_size(i) - h).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    (err < 0.005).then(|| items[at])
}

fn round_cm(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn clamp_height_step(x: f32) -> f32 {
    let r = round_cm(x);
    if r.abs() < 0.005 { 0.0 } else { r.clamp(-0.30, 0.30) }
}

/// The height of the old merged-slot item still on the car: from a saved old item id when there is one,
/// else from the current raise minus the stock raise and the split rows' own heights.
fn merged_delta(
    sf: f32,
    sr: f32,
    current: Option<[f32; 2]>,
    stock: Option<[f32; 2]>,
    saved: Option<f32>,
) -> Option<f32> {
    if let Some(h) = saved.filter(|h| h.abs() >= 0.005) {
        return Some(h);
    }
    let ([r0, r1], [s0, s1]) = (current?, stock?);
    let (d0, d1) = (r0 - s0, r1 - s1);
    // Nothing on the car (no mod item survived): the saved rows are applied normally, not migrated.
    if d0.abs() < 0.005 && d1.abs() < 0.005 {
        return None;
    }
    let hf = d0 - sf;
    let hr = d1 - sr;
    let cf = round_cm(hf);
    let cr = round_cm(hr);
    if (hf - cf).abs() < 0.006
        && (hr - cr).abs() < 0.006
        && (cf - cr).abs() < 0.006
        && cf.abs() >= 0.005
        && cf.abs() <= 0.305
    {
        Some(cf.clamp(-0.30, 0.30))
    } else {
        None
    }
}

/// What the menu sees: per kind, the items the car can take.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub items: [Vec<u32>; 9],
}

struct State {
    car: Option<Entity>,
    /// The model key the items were read for: a car's items are its model's, not the instance's.
    model: u64,
    offer: Offer,
    /// What is on, per kind (by HORIZON).
    on: [Option<u32>; 9],
    /// What the menu asks, per kind.
    want: [Option<u32>; 9],
}

static STATE: Mutex<State> = Mutex::new(State {
    car: None,
    model: 0,
    offer: Offer { items: [const { Vec::new() }; 9] },
    on: [None; 9],
    want: [None; 9],
});

/// A stance set migrated from the old merged height slot, for the menu and the saved tune to pick up.
static MIGRATED: Mutex<Option<[Option<u32>; 9]>> = Mutex::new(None);

/// The migrated stance, once, when an old merged height item was moved to the split rows.
pub fn take_migrated() -> Option<[Option<u32>; 9]> {
    MIGRATED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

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

/// Puts stock (0 cm) in the middle of the height ramp — -30..-1 cm to its left, +1..+30 cm to its
/// right — and at the left end of every other kind's ramp.
fn build_ramp(kind: usize, order: Vec<Option<u32>>) -> Vec<Option<u32>> {
    if matches!(kind, HEIGHT_FRONT | HEIGHT_REAR) && order.len() == 60 {
        let mut ramp = order;
        ramp.insert(30, None);
        ramp
    } else {
        std::iter::once(None).chain(order).collect()
    }
}

/// The row's ramp: heights go -30..-1 cm, stock (0 cm), +1..+30 cm; every other kind has stock first,
/// then the car's items in the measured slot order, the smallest first.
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
    build_ramp(kind, order.into_iter().map(Some).collect())
}

fn next_entry(ramp: &[Option<u32>], current: Option<u32>, up: bool) -> Option<u32> {
    let Some(at) = ramp.iter().position(|&entry| entry == current) else {
        // A saved item the car no longer offers is taken as stock.
        return if up { ramp.iter().copied().flatten().next() } else { None };
    };
    let next = if up { (at + 1).min(ramp.len().saturating_sub(1)) } else { at.saturating_sub(1) };
    ramp.get(next).copied().flatten()
}

/// The next item in the menu's ramp: heights step through -30..-1 cm, stock (0 cm), +1..+30 cm; every
/// other kind has stock at the left end, then the items by size.
pub fn step(kind: usize, current: Option<u32>, up: bool) -> Option<u32> {
    next_entry(&entries(kind), current, up)
}

/// Moves an old merged-slot (`0xE6DE018F`) height item, whether saved or still on the car, to the split
/// front / rear rows, keeping the car at the same height. Runs once when a car is entered.
fn migrate(st: &mut State, v: Entity, model: u64) {
    if st.offer.items[HEIGHT_FRONT].len() != 60 || st.offer.items[HEIGHT_REAR].len() != 60 {
        return;
    }
    // 1. Old builds saved the merged item in the stance row (index 6 or 7); clear it and keep its height.
    let mut saved_merged: Option<(u32, f32)> = None;
    for i in 0..st.want.len() {
        if let Some(id) = st.want[i]
            && let Some(h) = merged_height(id)
        {
            saved_merged = Some((id, h));
            st.want[i] = None;
        }
    }
    let old_front = st.want[HEIGHT_FRONT].filter(|&id| st.offer.items[HEIGHT_FRONT].contains(&id));
    let old_rear = st.want[HEIGHT_REAR].filter(|&id| st.offer.items[HEIGHT_REAR].contains(&id));
    let sf = height_of_offer(st, HEIGHT_FRONT, old_front).unwrap_or(0.0);
    let sr = height_of_offer(st, HEIGHT_REAR, old_rear).unwrap_or(0.0);
    // 2. The old item still on the car, if its height shows in the current raise.
    let current = super::handling::current_raise(v);
    let stock = stock_raise(model);
    let merged = merged_delta(sf, sr, current, stock, saved_merged.map(|(_, h)| h));
    let Some(h) = merged.filter(|h| h.abs() >= 0.005) else {
        // No merged item: a residual on one axle alone is a split item still on the car from a save
        // whose row no longer names it: remember it so a stock row takes it off.
        if let (Some([r0, r1]), Some([s0, s1])) = (current, stock) {
            let (cf, cr) = (round_cm(r0 - s0 - sf), round_cm(r1 - s1 - sr));
            if cr.abs() < 0.005 && cf.abs() >= 0.005 && cf.abs() <= 0.305 {
                if let Some(id) = item_for_height(st, HEIGHT_FRONT, cf.clamp(-0.30, 0.30)) {
                    st.on[HEIGHT_FRONT] = Some(id);
                }
            }
            if cf.abs() < 0.005 && cr.abs() >= 0.005 && cr.abs() <= 0.305 {
                if let Some(id) = item_for_height(st, HEIGHT_REAR, cr.clamp(-0.30, 0.30)) {
                    st.on[HEIGHT_REAR] = Some(id);
                }
            }
        }
        return;
    };
    let new_sf = clamp_height_step(sf + h);
    let new_sr = clamp_height_step(sr + h);
    let new_front = if new_sf.abs() < 0.005 { None } else { item_for_height(st, HEIGHT_FRONT, new_sf) };
    let new_rear = if new_sr.abs() < 0.005 { None } else { item_for_height(st, HEIGHT_REAR, new_sr) };
    if (new_sf.abs() >= 0.005 && new_front.is_none()) || (new_sr.abs() >= 0.005 && new_rear.is_none()) {
        tracing::warn!(merged = h, new_sf, new_sr, "horizon stance: no split height item for the migrated height");
        return;
    }
    // 3. Take the old merged item off the car.
    let remove_id = saved_merged.map(|(id, _)| id).or_else(|| merged_item_for_height(h));
    if let Some(id) = remove_id {
        let handle = Box::new(v.0);
        // SAFETY: the game's remove (handle, item) under the guard; `handle` lives across.
        let _ = unsafe { guarded(base() + REMOVE_ITEM, handle.as_ptr() as usize, id as usize) };
        tracing::info!(item = format!("{id:#010x}"), merged = h, "horizon stance: old merged height item removed");
    }
    // 4. The split rows keep the car's height: what the old merged item lifted is added to both ends.
    st.on[HEIGHT_FRONT] = old_front;
    st.on[HEIGHT_REAR] = old_rear;
    st.want[HEIGHT_FRONT] = new_front;
    st.want[HEIGHT_REAR] = new_rear;
    *MIGRATED.lock().unwrap_or_else(|e| e.into_inner()) = Some(st.want);
    super::handling::note_stance_change();
    tracing::info!(
        merged = h,
        old_front = ?old_front,
        old_rear = ?old_rear,
        new_front = ?new_front,
        new_rear = ?new_rear,
        "horizon stance: height migrated to the split rows"
    );
}

#[cfg(test)]
mod tests {
    use super::{
        HEIGHT_FRONT, STOCK_RAISE, WHEEL_WIDTH_FRONT, WIDTH_DELTAS, build_ramp, clamp_height_step, merged_delta,
        merged_height, merged_item_for_height, next_entry, round_cm, slot_order, stock_raise, width_delta,
    };

    #[test]
    fn the_height_ramp_puts_stock_in_the_middle() {
        let order: Vec<Option<u32>> = (0..60).map(Some).collect();
        let ramp = build_ramp(HEIGHT_FRONT, order);
        assert_eq!(ramp.len(), 61);
        assert_eq!(ramp[30], None);
        // From stock, right goes to the first positive step and left to the last negative one.
        assert_eq!(next_entry(&ramp, None, true), Some(30));
        assert_eq!(next_entry(&ramp, None, false), Some(29));
        // The other kinds keep stock at the left end.
        let width = build_ramp(WHEEL_WIDTH_FRONT, vec![Some(1), Some(2)]);
        assert_eq!(width, vec![None, Some(1), Some(2)]);
    }

    #[test]
    fn the_old_merged_height_item_is_known() {
        assert_eq!(merged_height(0xed21_c475), Some(0.17));
        assert_eq!(merged_item_for_height(0.17), Some(0xed21_c475));
        assert_eq!(merged_height(0x8565_8fbe), None);
    }

    #[test]
    fn stock_raise_is_sorted_and_has_the_banshee() {
        assert!(STOCK_RAISE.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(stock_raise(0x4892_be1f_9e76_de37), Some([0.015, 0.015]));
        assert_eq!(stock_raise(0xdead_beef), None);
    }

    #[test]
    fn the_old_lift_is_recovered_from_the_raise() {
        // Banshee: stock raise 0.015, old merged +0.17 and split -0.01 on both ends -> current 0.175.
        assert_eq!(merged_delta(-0.01, -0.01, Some([0.175, 0.175]), Some([0.015, 0.015]), None), Some(0.17));
        assert_eq!(merged_delta(0.0, 0.0, Some([0.185, 0.185]), Some([0.015, 0.015]), None), Some(0.17));
        assert_eq!(merged_delta(-0.01, -0.01, Some([0.005, 0.005]), Some([0.015, 0.015]), None), None);
        // A car with no height item on it (saved rows only) has no old merged item to migrate.
        assert_eq!(merged_delta(-0.01, -0.01, Some([0.015, 0.015]), Some([0.015, 0.015]), None), None);
        assert_eq!(merged_delta(0.0, 0.0, None, None, Some(0.17)), Some(0.17));
    }

    #[test]
    fn heights_snap_to_whole_centimetres_and_the_game_limits() {
        assert_eq!(clamp_height_step(0.160_000_01), 0.16);
        assert_eq!(clamp_height_step(0.004), 0.0);
        assert_eq!(clamp_height_step(0.45), 0.30);
        assert_eq!(clamp_height_step(-0.45), -0.30);
        assert_eq!(round_cm(0.174), 0.17);
        assert_eq!(round_cm(-0.174), -0.17);
    }

    #[test]
    fn width_deltas_are_sorted_and_known() {
        assert!(WIDTH_DELTAS.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(width_delta(0x0241_6386), Some(-0.06));
        assert_eq!(width_delta(0x1957_27e4), Some(0.3));
        assert_eq!(width_delta(0xdead_beef), None);
    }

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
        let h = slot_order(HEIGHT_FRONT, 60).unwrap();
        assert_eq!(h.first().copied(), Some(29));
        assert_eq!(h.get(29).copied(), Some(0));
        assert_eq!(h.get(30).copied(), Some(30));
        assert_eq!(h.last().copied(), Some(59));
        assert!(slot_order(WHEEL_WIDTH_FRONT, 7).is_none());
    }
}

/// Asks for all kinds at once (a saved tune).
pub fn set_all(want: [Option<u32>; 9]) {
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
        super::forget_readable_pages();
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
        st.on = [None; 9];
        migrate(&mut st, v, model);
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
        if matches!(k, HEIGHT_FRONT | HEIGHT_REAR) {
            // The game replaced the handling components: the wheels have to be bound to the new raise,
            // and the body re-seated on the ground once they are.
            super::handling::note_stance_change();
            let _ = super::call(super::SET_VEHICLE_ON_GROUND_PROPERLY, &[v.0[0], v.0[1], 0, 0, 0]);
        }
    }
}
