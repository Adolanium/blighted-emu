// SPDX-License-Identifier: AGPL-3.0-or-later
//! The siege turrets of the client: what each turret slice of its paks says of the turret, which
//! no state of the server does. Each row is the `TurretComponent` of the slice named above it.
//!
//! Checked against the retail calls: the facet of the T1 and T2 repeater, the T3 ballista and the
//! T3 cannon platform is the one their 4145 and 4273 name (`CAP-0062`, `CAP-0053`,
//! `joining_defending_war_2`, `RS_offensive_war`), and the aims stop at the slice's limits (85.0
//! degrees of a T2 repeater, `joining_defending_war_2`).

use crate::world::{TurretFire, TurretSlice};

/// The shots a ballista counts before it starts at 1 again (Observed: the last byte of the 4274
/// of `turret_t3_ballista`, 1 to 4 and 1 again; the other ballistas Inferred).
const BALLISTA_SHOTS: u8 = 4;
/// A cannon counts none: the byte is 1 in each of 25 retail shots (Inferred for the explosive and
/// fire launchers, which no capture fires).
const NO_SHOT_COUNT: u8 = 1;

/// The turret slices of the wars, of Outpost Rush and of the Isle of Night.
pub const TURRET_SLICES: &[TurretSlice] = &[
    // slices/outpostrush/structures/or_turretcannon.dynamicslice
    TurretSlice {
        asset: [
            0x06, 0x4b, 0xe6, 0x9f, 0xf9, 0x55, 0x55, 0x68, 0xb4, 0x2e, 0x40, 0x4b, 0xe2, 0x7a,
            0x55, 0x79,
        ],
        facet_xor: 0x0000_002b_0000_0000,
        component: 0x98ab_a14b_ae50_6f51,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/platform/platform_t2_cannon_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0xdb, 0xbe, 0xd1, 0xfe, 0x2b, 0x23, 0x5c, 0x42, 0xa9, 0x13, 0x17, 0x65, 0xa7, 0xc0,
            0xcc, 0x4e,
        ],
        facet_xor: 0x9aaa_09e4_99df_b635,
        component: 0x26eb_5da7_2621_4d6d,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -20.0,
        pitch_max_deg: 25.0,
        fire_speed_mps: 50.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 3_000,
    },
    // slices/structures/siege/platform/platform_t2_firelauncher_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0x65, 0x9d, 0xa3, 0x15, 0xe6, 0x61, 0x57, 0x3f, 0x91, 0xc2, 0x12, 0xba, 0x8b, 0x77,
            0x17, 0x8e,
        ],
        facet_xor: 0xe85a_a9d0_9086_ec25,
        component: 0x26eb_5da7_2621_4d6d,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -20.0,
        pitch_max_deg: 25.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/platform/platform_t2_repeater_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0x60, 0x96, 0xb2, 0x9e, 0x2b, 0xb5, 0x53, 0x5a, 0x94, 0x95, 0xe4, 0x85, 0x40, 0x9b,
            0xff, 0xfd,
        ],
        facet_xor: 0xbcf4_b162_a3f9_bae2,
        component: 0x15a1_1d74_b6b3_4aa3,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 80.0,
        pitch_min_deg: -50.0,
        pitch_max_deg: 45.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 0.0,
        shot_wait_ms: 0,
    },
    // slices/structures/siege/platform/platform_t3_cannon_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0x4e, 0x41, 0xfe, 0xa1, 0x15, 0x8d, 0x57, 0x03, 0x97, 0xce, 0x29, 0x20, 0x35, 0x80,
            0x00, 0x42,
        ],
        facet_xor: 0x9aaa_09e4_99df_b635,
        component: 0x26eb_5da7_2621_4d6d,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -20.0,
        pitch_max_deg: 25.0,
        fire_speed_mps: 50.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 3_000,
    },
    // slices/structures/siege/platform/platform_t3_firelauncher_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0xd2, 0xcf, 0x37, 0x6d, 0xe4, 0x67, 0x59, 0x2c, 0x93, 0xc7, 0xfe, 0xa3, 0xd0, 0xc0,
            0x3f, 0x8d,
        ],
        facet_xor: 0xe85a_a9d0_9086_ec25,
        component: 0x26eb_5da7_2621_4d6d,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -20.0,
        pitch_max_deg: 25.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/platform/platform_t3_repeater_autobuild.dynamicslice
    TurretSlice {
        asset: [
            0x12, 0xb3, 0xf7, 0x5d, 0xc2, 0xbc, 0x52, 0x3e, 0xbf, 0x30, 0xea, 0xbf, 0xd1, 0xd9,
            0x4c, 0xe3,
        ],
        facet_xor: 0xbcf4_b162_a3f9_bae2,
        component: 0x15a1_1d74_b6b3_4aa3,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 80.0,
        pitch_min_deg: -50.0,
        pitch_max_deg: 45.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 0.0,
        shot_wait_ms: 0,
    },
    // slices/characters/expeditions/isleofnight/ion_ballista.dynamicslice
    TurretSlice {
        asset: [
            0xf6, 0x8a, 0x9e, 0x17, 0x8a, 0xb3, 0x52, 0x69, 0xaa, 0x84, 0x07, 0x0e, 0x17, 0x87,
            0x74, 0x43,
        ],
        facet_xor: 0x0000_0007_0000_0000,
        component: 0x4fa2_89a1_0d63_587d,
        fire: TurretFire::Projectile,
        shots: BALLISTA_SHOTS,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 60.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 2_500,
    },
    // slices/outpostrush/structures/or_turretballista.dynamicslice
    TurretSlice {
        asset: [
            0xb7, 0x5b, 0x31, 0x08, 0xc6, 0xd1, 0x5e, 0x7e, 0xab, 0x23, 0x2d, 0x70, 0x04, 0x3f,
            0xc1, 0x03,
        ],
        facet_xor: 0x0000_003a_0000_0000,
        component: 0x4fa2_89a1_0d63_587d,
        fire: TurretFire::Projectile,
        shots: BALLISTA_SHOTS,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 60.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 2_500,
    },
    // slices/outpostrush/structures/or_turretrepeater.dynamicslice
    TurretSlice {
        asset: [
            0xab, 0xc3, 0x23, 0x26, 0xa6, 0xd1, 0x5e, 0x58, 0x8d, 0x22, 0x9a, 0xe7, 0xd8, 0x23,
            0x26, 0x64,
        ],
        facet_xor: 0x0000_001c_0000_0000,
        component: 0x090a_d46b_74de_9162,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 1800.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 0,
    },
    // slices/structures/siege/turret/turret_t1_ballista.dynamicslice
    TurretSlice {
        asset: [
            0x7c, 0x54, 0x12, 0x16, 0x11, 0x8d, 0x55, 0xae, 0x96, 0x25, 0x90, 0xf9, 0x06, 0xb3,
            0xd3, 0x93,
        ],
        facet_xor: 0x172b_6259_77aa_d6f6,
        component: 0x4fa2_89a1_0d63_587d,
        fire: TurretFire::Projectile,
        shots: BALLISTA_SHOTS,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 60.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 2_500,
    },
    // slices/structures/siege/turret/turret_t1_explosivelauncher.dynamicslice
    TurretSlice {
        asset: [
            0xe3, 0x93, 0xff, 0xd3, 0xdf, 0xa2, 0x51, 0x52, 0xa2, 0x03, 0x71, 0xea, 0x41, 0xde,
            0x0c, 0x23,
        ],
        facet_xor: 0x9e87_1fc7_fb60_27ea,
        component: 0x98ab_a14b_ae50_6f51,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/turret/turret_t1_repeater.dynamicslice
    TurretSlice {
        asset: [
            0xc4, 0xa2, 0xa0, 0x51, 0x78, 0x4d, 0x57, 0xf6, 0x91, 0xb2, 0xaa, 0xd6, 0x43, 0x30,
            0xcf, 0x03,
        ],
        facet_xor: 0x7b12_6a0a_34a2_1729,
        component: 0x090a_d46b_74de_9162,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 85.0,
        pitch_min_deg: -50.0,
        pitch_max_deg: 45.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 0,
    },
    // slices/structures/siege/turret/turret_t2_ballista.dynamicslice
    TurretSlice {
        asset: [
            0x15, 0xaa, 0x9e, 0x85, 0x70, 0xd6, 0x53, 0xac, 0x96, 0x82, 0x9b, 0x95, 0xb9, 0x19,
            0x61, 0xac,
        ],
        facet_xor: 0x7bff_625b_eb81_7e3b,
        component: 0x4fa2_89a1_0d63_587d,
        fire: TurretFire::Projectile,
        shots: BALLISTA_SHOTS,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 60.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 2_500,
    },
    // slices/structures/siege/turret/turret_t2_explosivelauncher.dynamicslice
    TurretSlice {
        asset: [
            0x90, 0x15, 0x05, 0xf4, 0x19, 0x48, 0x59, 0x2e, 0x9d, 0x6b, 0x3a, 0xc7, 0x43, 0x93,
            0xef, 0xa4,
        ],
        facet_xor: 0xf90e_5a14_4eb0_9fb2,
        component: 0x8be4_3a65_e2e8_5fed,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/turret/turret_t2_repeater.dynamicslice
    TurretSlice {
        asset: [
            0xd1, 0x00, 0x0d, 0x79, 0xba, 0x71, 0x5e, 0xae, 0x9e, 0x23, 0x82, 0xd2, 0x52, 0xd9,
            0xe6, 0xd5,
        ],
        facet_xor: 0x06f0_3ea2_159d_e653,
        component: 0x36b8_00a3_7ce6_d7c1,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 85.0,
        pitch_min_deg: -50.0,
        pitch_max_deg: 45.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 0.0,
        shot_wait_ms: 0,
    },
    // slices/structures/siege/turret/turret_t3_ballista.dynamicslice
    TurretSlice {
        asset: [
            0xbd, 0xe9, 0xfd, 0x6b, 0xc0, 0xa8, 0x58, 0x42, 0xa6, 0x3d, 0xb0, 0x7b, 0xce, 0x88,
            0x12, 0x1f,
        ],
        facet_xor: 0x883d_6c28_4a4c_6e35,
        component: 0x4fa2_89a1_0d63_587d,
        fire: TurretFire::Projectile,
        shots: BALLISTA_SHOTS,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 60.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 2_500,
    },
    // slices/structures/siege/turret/turret_t3_explosivelauncher.dynamicslice
    TurretSlice {
        asset: [
            0xaf, 0x4f, 0x99, 0xc1, 0xec, 0xf0, 0x5c, 0xe9, 0xaf, 0x1a, 0x34, 0x57, 0xed, 0x67,
            0x14, 0x5a,
        ],
        facet_xor: 0x867e_64f9_eff3_cd56,
        component: 0x36cd_94be_bc2a_8174,
        fire: TurretFire::Projectile,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 75.0,
        pitch_min_deg: -40.0,
        pitch_max_deg: 30.0,
        fire_speed_mps: 45.0,
        gravity_mps2: 13.0,
        shot_wait_ms: 5_000,
    },
    // slices/structures/siege/turret/turret_t3_repeater.dynamicslice
    TurretSlice {
        asset: [
            0xcc, 0x00, 0xf0, 0x43, 0x06, 0xa5, 0x50, 0xbd, 0x80, 0xf8, 0x3d, 0x77, 0xfd, 0x3c,
            0x51, 0xdb,
        ],
        facet_xor: 0xe534_5ad8_f40c_bf7d,
        component: 0x0dff_d470_5640_5e9a,
        fire: TurretFire::Repeater,
        shots: NO_SHOT_COUNT,
        yaw_max_deg: 85.0,
        pitch_min_deg: -50.0,
        pitch_max_deg: 45.0,
        fire_speed_mps: 1000.0,
        gravity_mps2: 0.0,
        shot_wait_ms: 0,
    },
];

#[cfg(test)]
mod tests {
    use nw_messages::facet_of_raw_id;

    use super::*;

    /// The T3 ballista of `CAP-0062` 1800.7 s: its card and the facet its 4273 calls name.
    #[test]
    fn the_retail_ballista_has_the_facet_of_its_calls() {
        const CARD: [u8; nw_messages::RAW_ID_LEN] =
            *b"\x9e\xd8\x18\xe9\xe0\x73\xd3\x52\x2a\xb3\xf6\xd3\x8d\xa0\x3d\x94";
        const ASSET: [u8; nw_messages::RAW_ID_LEN] =
            *b"\xbd\xe9\xfd\x6b\xc0\xa8\x58\x42\xa6\x3d\xb0\x7b\xce\x88\x12\x1f";
        let ballista = TURRET_SLICES
            .iter()
            .find(|slice| slice.asset == ASSET)
            .expect("the slice is in the table");
        assert_eq!(
            ballista.facet_of(facet_of_raw_id(&CARD)),
            0x2a90_a969_b0b8_0f28
        );
        assert_eq!(ballista.fire, TurretFire::Projectile);
    }
}
