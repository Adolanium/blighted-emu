// SPDX-License-Identifier: AGPL-3.0-or-later
//! what retail shows of the thrown spells of the mobs that the install does not say.

/// where the spells start that leave a joint which the clip moves, m from their caster's place: to
/// the right of its look, along it, up. a clip of the install does not say where the joint is when
/// the server throws.
///
/// Observed (retail): the first place of 28 and 21 shots of the corrupted nagas, 9 waves of Imhotep,
/// 60 shots of the baroness, 9 chains of Yonas, 90 gusts of the sirens, 44 waves of the ice
/// commander, 51 of the mindthief, 95 of Morgaine, 8 of the catacombs guardian and 4 of the blind
/// seraph. Inferred: the two side waves of Imhotep start as the middle one, the first wave of the
/// guardian as its third.
pub const JOINT_STARTS: [(&str, [f32; 3]); 24] = [
    (
        "AI_Naga_Corrupted_Corruption_Shot_Arrow",
        [0.83, 2.90, 2.00],
    ),
    (
        "AI_Catacombs_Naga_Corrupted_Corruption_Shot_Arrow",
        [0.83, 2.90, 2.00],
    ),
    ("AI_Imhotep_Wave_Projectile", [0.0, 0.79, 1.47]),
    ("AI_Imhotep_Wave_Projectile_P3_L", [0.0, 0.79, 1.47]),
    ("AI_Imhotep_Wave_Projectile_P3_R", [0.0, 0.79, 1.47]),
    ("AI_Upyr_Baroness_Archer_Projectile", [0.16, 1.89, 3.72]),
    ("AI_Yonas_Chain_Pull", [0.35, 1.11, 1.04]),
    ("Dryad_Siren_GustingSlashL", [0.14, 2.09, 2.16]),
    ("Dryad_Siren_GustingSlashR", [0.17, 2.55, 2.14]),
    ("Catacombs_Dryad_Siren_GustingSlashL", [0.11, 2.24, 2.09]),
    ("Catacombs_Dryad_Siren_GustingSlashR", [0.12, 2.72, 2.36]),
    ("AI_Ice_Commander_Shockwave", [0.11, 1.46, 1.72]),
    ("AI_Upyr_Mindthief_Projectile", [0.05, 1.36, 0.73]),
    ("AI_Upyr_Morgaine_Projectile_Wave", [1.93, -0.61, 2.51]),
    ("AI_Upyr_Morgaine_Projectile_Wave_1", [1.93, -0.61, 2.51]),
    ("AI_Upyr_Morgaine_Projectile_Wave_2", [1.93, -0.61, 2.51]),
    ("AI_Upyr_Morgaine_Projectile_Wave_3", [1.93, -0.61, 2.51]),
    ("AI_Upyr_Morgaine_Projectile_Wave_4", [1.93, -0.61, 2.51]),
    (
        "AI_Catacombs_AncientGuardian_Heavy_Projectile",
        [0.04, -1.37, 0.85],
    ),
    (
        "AI_Catacombs_AncientGuardian_Heavy_Projectile_Deg30",
        [-0.01, -3.21, 0.92],
    ),
    (
        "AI_Catacombs_AncientGuardian_Heavy_Projectile_Deg90",
        [0.02, -2.37, 1.01],
    ),
    (
        "AI_Catacombs_AncientGuardian_Heavy_Projectile_Deg330",
        [0.04, -1.37, 0.85],
    ),
    (
        "AI_Trial_Quest_Seraphim_Boss_Blind_Seraph_Projectile_Wave_Flurry_A",
        [0.64, 1.18, 1.84],
    ),
    (
        "AI_Trial_Quest_Seraphim_Boss_Blind_Seraph_Projectile_Wave_Flurry_B",
        [0.89, 0.44, 1.90],
    ),
];

/// the ranged attack (profile, name) whose shot ends on a body and yet names its spell. Observed
/// (retail): 15 of 15 shots of `Empress_Corruption_Blast`; of the others only those that go through
/// bodies do, and the chain of Yonas
pub const NAMES_ITS_SPELL: (&str, &str) = ("AI_Empress", "Blast");
