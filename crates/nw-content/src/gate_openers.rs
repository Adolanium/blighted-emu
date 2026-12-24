// SPDX-License-Identifier: AGPL-3.0-or-later
//! What opened each gate of the instance levels on retail, for the quest guide of the light client
//! bot: a player learns it by play, and no client table names it. The sims open the gates by the
//! levels' own scripts ([`crate::level_scripts`]) and do not read this.
//!
//! Observed: 65 retail captures of the 28 level scripts below. An opener is a use or an encounter
//! step right before the gate got its open state or its card went. A gate that is not here opened
//! in no capture.

/// What opened a gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opener {
    /// A use of the gate-like object of this name of the same level script; the gate itself, when
    /// the players work it.
    Gate(&'static str),
    /// A step of the encounter of this name of the same level script.
    Fight(&'static str),
}

/// A gate by its name, with what opened it.
type OpenedGate = (&'static str, &'static [Opener]);

/// The gates of each level script slice, sorted by slice and by gate.
const GATE_OPENERS: &[(&str, &[OpenedGate])] = &[
    (
        "slices/dungeon/apophisbrimstone/apophisscript.dynamicslice",
        &[
            ("BossFogwall_1", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_2", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_3", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_4", &[Opener::Fight("EncounterBoss")]),
        ],
    ),
    (
        "slices/dungeon/caerdunbrightwood/caerdunscript.dynamicslice",
        &[
            ("BossFogwall_1", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_2", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_3", &[Opener::Fight("EncounterBoss")]),
            ("BossFogwall_4", &[Opener::Fight("EncounterBoss")]),
        ],
    ),
    (
        "slices/dungeon/draculadunwood/draculascript.dynamicslice",
        &[("BossGate", &[Opener::Fight("DraculaEnc")])],
    ),
    (
        "slices/dungeon/empresszhou/script_questempresszhou.dynamicslice",
        &[
            ("FogwallDock01", &[Opener::Fight("Enc_Quest_Empress_Zhou")]),
            ("FogwallDock02", &[Opener::Fight("Enc_Quest_Empress_Zhou")]),
            ("FogwallDock03", &[Opener::Fight("Enc_Quest_Empress_Zhou")]),
            ("FogwallStairs", &[Opener::Fight("Enc_Quest_Empress_Zhou")]),
        ],
    ),
    (
        "slices/dungeon/gawain/gawainscript.dynamicslice",
        &[("BossFogwall", &[Opener::Fight("EncounterBoss")])],
    ),
    (
        "slices/dungeon/heartforge/heartforgescript.dynamicslice",
        &[("BossFogwallTemp", &[Opener::Fight("EncounterBoss")])],
    ),
    (
        "slices/dungeon/levelscripts/amrinedungeon.dynamicslice",
        &[
            ("BridgeEntranceDoor", &[Opener::Gate("BridgeEntranceDoor")]),
            ("BridgeExitDoor", &[Opener::Fight("EncounterGrunt")]),
            ("ChamberExitDoor", &[Opener::Fight("EncounterChamber")]),
            ("EntranceExitDoor", &[Opener::Fight("EncounterEntrance")]),
            (
                "LightBridge",
                &[
                    Opener::Fight("EncounterGrunt"),
                    Opener::Gate("PressureGlyph"),
                ],
            ),
            (
                "ObeliskEntryDoor",
                &[
                    Opener::Fight("EncounterChamber"),
                    Opener::Fight("EncounterBoss"),
                ],
            ),
            ("PortalStoneArt", &[Opener::Fight("EncounterBoss")]),
            (
                "PressureGlyph",
                &[
                    Opener::Gate("PressureGlyph"),
                    Opener::Fight("EncounterBridge"),
                    Opener::Fight("EncounterGrunt"),
                ],
            ),
            ("PressureGlyph2", &[Opener::Gate("PressureGlyph2")]),
            ("PressureGlyph3", &[Opener::Gate("PressureGlyph3")]),
            (
                "PressureGlyphVestibule",
                &[
                    Opener::Gate("PressureGlyphVestibule"),
                    Opener::Fight("EncounterVestibule"),
                ],
            ),
            ("Pylon", &[Opener::Gate("Pylon")]),
            (
                "SpectralShrine",
                &[
                    Opener::Gate("SpectralShrine"),
                    Opener::Fight("EncounterChamber"),
                    Opener::Fight("EncounterBoss"),
                ],
            ),
            ("VestibuleEntranceDoor", &[Opener::Gate("Pylon")]),
            ("VestibuleExitDoor", &[Opener::Fight("EncounterVestibule")]),
            (
                "VestibuleGlyphDoor",
                &[
                    Opener::Gate("PressureGlyphVestibule"),
                    Opener::Fight("EncounterVestibule"),
                ],
            ),
        ],
    ),
    (
        "slices/dungeon/levelscripts/brimstonesands00dungeon.dynamicslice",
        &[
            ("Glyph_A", &[Opener::Gate("Glyph_A")]),
            ("Glyph_B", &[Opener::Gate("Glyph_B")]),
            ("Glyph_C", &[Opener::Gate("Glyph_C")]),
            ("Glyph_D", &[Opener::Gate("Glyph_D")]),
            ("Glyph_E", &[Opener::Gate("Glyph_E")]),
            ("Glyph_F", &[Opener::Gate("Glyph_F")]),
            (
                "GoliathsExitPortalStone",
                &[Opener::Gate("GoliathsExitPortalStone")],
            ),
            (
                "InteractObject_AncientConsole",
                &[Opener::Gate("InteractObject_AncientConsole")],
            ),
            ("PlazaGate", &[Opener::Gate("PlazaGate")]),
            ("PreCrassusGate", &[Opener::Gate("PreCrassusGate")]),
            ("PreScarabGate", &[Opener::Gate("PreScarabGate")]),
            (
                "RomanDefenseMidPointInteractObj",
                &[Opener::Gate("RomanDefenseMidPointInteractObj")],
            ),
            ("RomanGate", &[Opener::Gate("RomanGate")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/cutlasskeys00dungeon.dynamicslice",
        &[
            ("BlockerTreasure", &[Opener::Gate("BlockerTreasure")]),
            ("BridgeShipEnter", &[Opener::Gate("BridgeShipEnter")]),
            ("BridgeShipExit", &[Opener::Gate("BridgeShipExit")]),
            ("BridgeSirenBoss", &[Opener::Gate("BridgeSirenBoss")]),
            ("Fogwall_Admiral", &[Opener::Gate("Fogwall_Admiral")]),
            ("Fogwall_Siren", &[Opener::Gate("Fogwall_Siren")]),
            ("GateAdmiral", &[Opener::Gate("Fogwall_Admiral")]),
            (
                "GateAlligatorCage01",
                &[Opener::Gate("GateAlligatorCage01")],
            ),
            (
                "GateAlligatorCage02",
                &[Opener::Gate("GateAlligatorCage01")],
            ),
            (
                "GateAlligatorCage03",
                &[Opener::Gate("GateAlligatorCage03")],
            ),
            ("GateArenaIron", &[Opener::Gate("GateArenaIron")]),
            ("GateDocksEnter", &[Opener::Gate("GateDocksEnter")]),
            ("GateDocksExit", &[Opener::Gate("GateDocksExit")]),
            ("GateEntry", &[Opener::Gate("GateEntry")]),
            ("GateSirenBoss", &[Opener::Gate("GateSirenBoss")]),
            ("PortalStoneArt", &[Opener::Gate("PortalStoneArt")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/ebonscale00dungeon.dynamicslice",
        &[
            ("Interact_Gate1", &[Opener::Gate("Interact_Gate1")]),
            ("Interact_Gate2", &[Opener::Gate("Interact_Gate2")]),
            (
                "Interact_Gate3",
                &[
                    Opener::Fight("EncounterDock2"),
                    Opener::Gate("Interact_Gate3"),
                ],
            ),
            (
                "Interact_Gate4",
                &[
                    Opener::Fight("EncounterBarracks"),
                    Opener::Fight("EncounterEmpress"),
                    Opener::Gate("Interact_Gate4"),
                ],
            ),
            (
                "Interact_Gate5",
                &[
                    Opener::Fight("EncounterDock2"),
                    Opener::Fight("EncounterIsabella"),
                    Opener::Gate("Interact_Gate3"),
                ],
            ),
            (
                "Interact_PowderKeg1",
                &[Opener::Gate("Interact_PowderKeg1")],
            ),
            (
                "Interact_PowderKeg2",
                &[
                    Opener::Gate("Interact_PowderKeg2"),
                    Opener::Gate("Interact_PowderKeg1"),
                ],
            ),
            (
                "Interact_PowderKeg3",
                &[Opener::Gate("Interact_PowderKeg3")],
            ),
            ("Interact_PowderKeg4", &[Opener::Fight("EncounterDock1")]),
            ("Interact_PowderKeg5", &[Opener::Fight("EncounterDock2")]),
            ("Interact_Rockets", &[Opener::Gate("Interact_Rockets")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/edengrove00dungeon.dynamicslice",
        &[
            (
                "BlightWall_ArboretumEast",
                &[Opener::Gate("BlightWall_ArboretumEast")],
            ),
            (
                "BlightWall_ArboretumEast2",
                &[Opener::Gate("BlightWall_ArboretumEast2")],
            ),
            (
                "BlightWall_ArboretumWest",
                &[Opener::Gate("BlightWall_ArboretumWest")],
            ),
            (
                "BlightWall_Greenhouse",
                &[Opener::Gate("BlightWall_Greenhouse")],
            ),
            ("Bridge_Naga", &[Opener::Gate("Bridge_Naga")]),
            ("Door_ArboretumExit", &[Opener::Gate("Door_ArboretumExit")]),
            (
                "Door_ConservatoryExit",
                &[Opener::Fight("Encounter_Fulgda")],
            ),
            (
                "Door_Greenhouse_ArenaBlocker",
                &[
                    Opener::Gate("Door_Greenhouse_ArenaBlocker"),
                    Opener::Fight("EncounterBogMonster"),
                ],
            ),
            ("Door_HollowExit", &[Opener::Gate("Door_HollowExit")]),
            ("Door_MapRoom", &[Opener::Fight("EncounterBogMonster")]),
            (
                "Door_Naga_ArenaBlocker",
                &[
                    Opener::Fight("Encounter_Fulgda"),
                    Opener::Fight("EncounterNaga"),
                    Opener::Gate("Door_Naga_ArenaBlocker"),
                ],
            ),
            ("Door_NurseryExit", &[Opener::Fight("EncounterBeast")]),
            (
                "Interact_GetPurifyingFlame",
                &[Opener::Gate("Interact_GetPurifyingFlame")],
            ),
            (
                "Interact_ImbuedFont",
                &[Opener::Fight("Encounter_BlightedHallow")],
            ),
            (
                "Interact_ImbuedShrine",
                &[Opener::Gate("Interact_ImbuedShrine")],
            ),
            (
                "Interact_StartPurifyingFlame",
                &[Opener::Gate("Interact_StartPurifyingFlame")],
            ),
            (
                "Interact_VisualPurifyingFlame",
                &[
                    Opener::Gate("Interact_VisualPurifyingFlame"),
                    Opener::Fight("Encounter_Fulgda"),
                ],
            ),
            ("PortalStone_End", &[Opener::Gate("PortalStone_End")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/glacialtarndungeon.dynamicslice",
        &[
            (
                "Bridge01",
                &[Opener::Gate("Switch01"), Opener::Gate("Bridge01")],
            ),
            (
                "Bridge02",
                &[Opener::Gate("Bridge02"), Opener::Gate("IceSeal")],
            ),
            ("Button_path_01", &[Opener::Gate("Button_path_01")]),
            (
                "Button_path_02",
                &[Opener::Gate("Button_path_02"), Opener::Gate("Door_Path_02")],
            ),
            ("Button_path_03", &[Opener::Gate("Button_path_03")]),
            ("DoorBossEntrance", &[Opener::Fight("LothBoss")]),
            ("DoorBridge", &[Opener::Fight("MiloshEncounter")]),
            ("DoorBridge02", &[Opener::Fight("RothEncounter")]),
            ("DoorPistons", &[Opener::Fight("PistonsEncounter")]),
            ("DoorPromenade", &[Opener::Fight("DoorEncounter")]),
            ("DoorTrollEntrance", &[Opener::Fight("TrollBoss")]),
            ("DoorTrollExit", &[Opener::Fight("TrollBoss")]),
            (
                "Door_Path_01",
                &[
                    Opener::Gate("Button_path_01"),
                    Opener::Gate("Button_path_02"),
                ],
            ),
            (
                "Door_Path_02",
                &[Opener::Gate("Button_path_02"), Opener::Gate("Door_Path_02")],
            ),
            (
                "Door_Path_03",
                &[
                    Opener::Gate("Button_path_03"),
                    Opener::Gate("Button_path_02"),
                ],
            ),
            ("Door_Path_Amalgam", &[Opener::Gate("Door_Path_Amalgam")]),
            (
                "Door_Path_ToTroll",
                &[
                    Opener::Fight("BridgeEncounter"),
                    Opener::Gate("Door_Path_ToTroll"),
                ],
            ),
            ("DungeonExitArt", &[Opener::Gate("DungeonExitArt")]),
            (
                "IceSeal",
                &[Opener::Gate("Bridge02"), Opener::Gate("IceSeal")],
            ),
            (
                "PromenadeExit",
                &[Opener::Gate("Bridge02"), Opener::Gate("IceSeal")],
            ),
            (
                "Switch01",
                &[Opener::Gate("Switch01"), Opener::Gate("Bridge01")],
            ),
        ],
    ),
    (
        "slices/dungeon/levelscripts/greatcleave01dungeon.dynamicslice",
        &[
            ("CliffEntrance", &[Opener::Gate("CliffEntrance")]),
            ("CliffExit", &[Opener::Fight("SkarinEncounter")]),
            ("DungeonExitArt", &[Opener::Gate("DungeonExitArt")]),
            ("HeelDoor", &[Opener::Fight("HeelEncounter")]),
            ("HeelExit", &[Opener::Fight("HeelEncounterFinal")]),
            ("IfritDoor", &[Opener::Fight("FireNagaEncounter")]),
            ("IfritExit", &[Opener::Gate("LaserInteract")]),
            (
                "KnightDoor",
                &[
                    Opener::Fight("FireChampionEncounter"),
                    Opener::Gate("KnightDoor"),
                ],
            ),
            ("KnightExit", &[Opener::Gate("KnightExit")]),
            ("LaserEntrance", &[Opener::Fight("FireNagaEncounter")]),
            ("LaserInteract", &[Opener::Gate("LaserInteract")]),
            ("Lava", &[Opener::Fight("HeelEncounterFinal")]),
            (
                "PressurePlate",
                &[
                    Opener::Gate("PressurePlate"),
                    Opener::Fight("GhostRushEncounter"),
                ],
            ),
            (
                "PressurePlate",
                &[
                    Opener::Gate("PressurePlate"),
                    Opener::Fight("GhostRushEncounter"),
                ],
            ),
            ("ReliquaryEntrance", &[Opener::Gate("ReliquaryEntrance")]),
            ("ReliquaryGateExit", &[Opener::Gate("ReliquaryGateExit")]),
            (
                "ReliquaryGateExit02",
                &[Opener::Fight("GhostRushEncounter")],
            ),
            ("ReliquaryGateWing", &[Opener::Gate("ReliquarySeal")]),
            ("ReliquaryPlate", &[Opener::Gate("ReliquaryPlate")]),
            ("ReliquarySeal", &[Opener::Gate("ReliquarySeal")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/raidcutlasskeys00.dynamicslice",
        &[
            ("GateCh01Boss", &[Opener::Gate("GateCh01Boss")]),
            (
                "GateCh01Clearing",
                &[Opener::Fight("EncounterCh01Clearing")],
            ),
            ("GateCh01Entry", &[Opener::Gate("GateCh01Entry")]),
            (
                "GateCh01GlyphPillar",
                &[Opener::Gate("GateCh01GlyphPillar")],
            ),
            ("GateCh01Interior", &[Opener::Fight("EncounterCh01Cave")]),
            ("GateCh02BathEntry", &[Opener::Fight("EncounterCh02Bridge")]),
            (
                "GateCh02BathExit",
                &[
                    Opener::Fight("EncounterCh02BathNamed"),
                    Opener::Gate("GateCh02BathExit"),
                ],
            ),
            ("GateCh02BossArena", &[Opener::Fight("EncounterCh02Typhon")]),
            ("GateCh02MazeEntry", &[Opener::Gate("GateCh02MazeEntry")]),
            ("GateCh02MazeExit", &[Opener::Gate("GateCh02MazeExit")]),
            (
                "GateCh03BossArena",
                &[
                    Opener::Gate("GateCh03BossArena"),
                    Opener::Fight("EncounterCh03Boss"),
                ],
            ),
            (
                "GateCh03BossArenaExit",
                &[
                    Opener::Gate("GateCh03BossArenaExit"),
                    Opener::Fight("EncounterCh03Boss"),
                ],
            ),
            ("GateCh03Entry", &[Opener::Gate("GateCh03Entry")]),
            (
                "GateCh03Infection01",
                &[Opener::Gate("SwitchCh03Infection02")],
            ),
            (
                "GateCh03Infection02",
                &[Opener::Gate("SwitchCh03Infection02")],
            ),
            ("GateCh03Medusa", &[Opener::Gate("SwitchCh03Medusa02")]),
            ("GateCh03SplitA01", &[Opener::Gate("GateCh03SplitA01")]),
            ("GateCh03SplitA02", &[Opener::Gate("GateCh03SplitA02")]),
            (
                "GateCh03SplitA03",
                &[
                    Opener::Fight("EncounterCh03SplitA01"),
                    Opener::Gate("GateCh03SplitA03"),
                ],
            ),
            (
                "GateCh03SplitAFinal",
                &[Opener::Fight("EncounterCh03SplitA02")],
            ),
            ("GateCh03SplitB01", &[Opener::Gate("GateCh03SplitB01")]),
            (
                "GateCh03SplitB02",
                &[
                    Opener::Gate("GateCh03SplitB02"),
                    Opener::Fight("EncounterCh03SplitB01"),
                ],
            ),
            ("GateCh03SplitB03", &[Opener::Gate("GateCh03SplitB03")]),
            (
                "GateCh03SplitBFinal",
                &[
                    Opener::Gate("GateCh03SplitBFinal"),
                    Opener::Fight("EncounterCh03SplitB02"),
                ],
            ),
            ("PortalStoneArt", &[Opener::Fight("EncounterCh03Boss")]),
            (
                "SwitchCh03Infection01",
                &[Opener::Gate("SwitchCh03Infection01")],
            ),
            (
                "SwitchCh03Infection02",
                &[Opener::Gate("SwitchCh03Infection02")],
            ),
            ("SwitchCh03Medusa01", &[Opener::Gate("SwitchCh03Medusa01")]),
            ("SwitchCh03Medusa02", &[Opener::Gate("SwitchCh03Medusa02")]),
            ("SwitchCh03SplitA01", &[Opener::Gate("GateCh03SplitB01")]),
            ("SwitchCh03SplitA02", &[Opener::Gate("GateCh03SplitB03")]),
            ("SwitchCh03SplitB01", &[Opener::Gate("GateCh03SplitA01")]),
            ("SwitchCh03SplitB02", &[Opener::Gate("GateCh03SplitA02")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/reekwater00dungeon.dynamicslice",
        &[
            ("BridgeNaga", &[Opener::Fight("EncounterBossNaga")]),
            ("DoorBathHouse", &[Opener::Gate("DoorBathHouse")]),
            (
                "DoorControlRoom01",
                &[Opener::Fight("EncounterControlRoom02")],
            ),
            ("DoorControlRoom02", &[Opener::Gate("DoorControlRoom02")]),
            (
                "DoorLastWalk01",
                &[
                    Opener::Fight("EncounterBossNaga"),
                    Opener::Gate("DoorLastWalk01"),
                    Opener::Fight("EncounterLastWalk02B"),
                    Opener::Fight("EncounterLastWalk02A"),
                ],
            ),
            (
                "DoorLastWalk02",
                &[
                    Opener::Fight("EncounterBossNaga"),
                    Opener::Gate("DoorLastWalk01"),
                    Opener::Fight("EncounterLastWalk01A"),
                ],
            ),
            (
                "DoorLastWalk03",
                &[
                    Opener::Gate("DoorLastWalk01"),
                    Opener::Fight("EncounterLastWalk03B"),
                    Opener::Gate("DoorLastWalk03"),
                ],
            ),
            (
                "DoorLastWalk04",
                &[
                    Opener::Fight("EncounterLastWalk02B"),
                    Opener::Fight("EncounterLastWalk02A"),
                ],
            ),
            (
                "DoorLastWalk05",
                &[
                    Opener::Fight("EncounterLastWalk02B"),
                    Opener::Fight("EncounterLastWalk02A"),
                ],
            ),
            ("DoorOstium", &[Opener::Gate("DoorOstium")]),
            ("DoorOstium02", &[Opener::Fight("EncounterOstium02")]),
            (
                "DoorOstium03",
                &[
                    Opener::Fight("EncounterOstium01"),
                    Opener::Fight("EncounterOstium02"),
                ],
            ),
            (
                "DoorTributarium",
                &[
                    Opener::Fight("EncounterTributarium02"),
                    Opener::Gate("DoorTributarium"),
                    Opener::Fight("EncounterBathHouse02"),
                ],
            ),
            (
                "DoorWell01_a",
                &[
                    Opener::Gate("DoorWell01_a"),
                    Opener::Fight("EncounterWellDoor"),
                ],
            ),
            (
                "DoorWell01_b",
                &[
                    Opener::Fight("EncounterWellDoor"),
                    Opener::Gate("DoorWell01_b"),
                ],
            ),
            (
                "MonsterCloset_LastWalk_01_A",
                &[Opener::Fight("EncounterLastWalk01A")],
            ),
            (
                "MonsterCloset_LastWalk_02_A",
                &[
                    Opener::Fight("EncounterLastWalk02A"),
                    Opener::Fight("EncounterLastWalk02B"),
                ],
            ),
            (
                "MonsterCloset_LastWalk_02_B",
                &[
                    Opener::Fight("EncounterLastWalk02A"),
                    Opener::Fight("EncounterLastWalk02B"),
                ],
            ),
            (
                "MonsterCloset_LastWalk_03_B",
                &[Opener::Fight("EncounterLastWalk03B")],
            ),
            ("OstiumDoorGlyph01", &[Opener::Gate("OstiumDoorGlyph01")]),
            (
                "OstiumDoorGlyph02",
                &[
                    Opener::Gate("OstiumDoorGlyph02"),
                    Opener::Fight("EncounterOstium02"),
                ],
            ),
            ("PortalStone", &[Opener::Gate("PortalStone")]),
            ("PressurePlate01", &[Opener::Gate("PressurePlate01")]),
            (
                "PressurePlate02",
                &[
                    Opener::Gate("PressurePlate02"),
                    Opener::Fight("EncounterLastWalk02A"),
                    Opener::Fight("EncounterLastWalk01A"),
                ],
            ),
            ("PressurePlate03", &[Opener::Gate("PressurePlate03")]),
            (
                "SmallPressurePlateGlyph01",
                &[Opener::Gate("SmallPressurePlateGlyph01")],
            ),
            (
                "SmallPressurePlateGlyph02",
                &[Opener::Gate("SmallPressurePlateGlyph02")],
            ),
            (
                "SmallPressurePlateGlyph03",
                &[Opener::Gate("SmallPressurePlateGlyph03")],
            ),
            (
                "SmallPressurePlateGlyph04",
                &[Opener::Gate("SmallPressurePlateGlyph04")],
            ),
            (
                "SmallPressurePlateGlyph05",
                &[
                    Opener::Gate("SmallPressurePlateGlyph05"),
                    Opener::Fight("EncounterOstium02"),
                ],
            ),
            (
                "SmallPressurePlateGlyph06",
                &[Opener::Gate("SmallPressurePlateGlyph06")],
            ),
            (
                "SwitchWell01",
                &[
                    Opener::Gate("DoorWell01_a"),
                    Opener::Gate("SwitchWell01"),
                    Opener::Fight("EncounterWellDoor"),
                ],
            ),
        ],
    ),
    (
        "slices/dungeon/levelscripts/restlessshores01dungeon.dynamicslice",
        &[
            ("InteractBridge_00", &[Opener::Gate("InteractSwitch_01")]),
            (
                "InteractCoreGate_00",
                &[Opener::Fight("EncounterCorruptedCore_00")],
            ),
            (
                "InteractCoreGate_01",
                &[Opener::Fight("EncounterCorruptedCore_00")],
            ),
            (
                "InteractCoreGate_02",
                &[Opener::Fight("EncounterCorruptedCore_00")],
            ),
            (
                "InteractCoreGate_03",
                &[Opener::Fight("EncounterCorruptedCore_00")],
            ),
            (
                "InteractCorruptShrine_00",
                &[
                    Opener::Fight("EncounterCorruptedCore_00"),
                    Opener::Fight("EncounterCoreSwordsman_02"),
                ],
            ),
            (
                "InteractCorruptedWall_00",
                &[Opener::Fight("EncounterMiniboss_00")],
            ),
            (
                "InteractDoorPriest_00",
                &[
                    Opener::Gate("InteractDoorPriest_00"),
                    Opener::Fight("EncounterMiniboss_00"),
                ],
            ),
            ("InteractDoor_00", &[Opener::Gate("InteractGlyph_00b")]),
            ("InteractDoor_01a", &[Opener::Gate("InteractObelisk_00")]),
            ("InteractDoor_02", &[Opener::Fight("EncounterDoor_02")]),
            ("InteractDoor_03", &[Opener::Gate("InteractDoor_03")]),
            (
                "InteractDoor_04",
                &[
                    Opener::Gate("InteractDoor_04"),
                    Opener::Fight("EncounterTendril_00"),
                ],
            ),
            (
                "InteractDoor_04a",
                &[
                    Opener::Fight("EncounterDoor_04a"),
                    Opener::Gate("InteractDoor_04a"),
                ],
            ),
            (
                "InteractDoor_04b",
                &[
                    Opener::Fight("EncounterDoor_04a"),
                    Opener::Gate("InteractDoor_04a"),
                ],
            ),
            ("InteractDoor_04c", &[Opener::Gate("InteractDoor_04c")]),
            (
                "InteractDoor_04d",
                &[Opener::Fight("EncounterOptionalNamed_00")],
            ),
            (
                "InteractDoor_04e",
                &[Opener::Fight("EncounterOptionalNamed_00")],
            ),
            (
                "InteractDoor_04f",
                &[
                    Opener::Gate("InteractDoor_04g"),
                    Opener::Gate("InteractDoor_04f"),
                ],
            ),
            (
                "InteractDoor_04g",
                &[
                    Opener::Gate("InteractDoor_04g"),
                    Opener::Gate("InteractDoor_04f"),
                ],
            ),
            ("InteractDoor_05", &[Opener::Gate("InteractDoor_05")]),
            ("InteractDoor_06", &[Opener::Fight("EncounterMiniboss_00")]),
            ("InteractDoor_07", &[Opener::Gate("InteractObelisk_01")]),
            ("InteractDoor_08", &[Opener::Fight("EncounterBear_00")]),
            ("InteractDoor_09", &[Opener::Gate("InteractDoor_09")]),
            (
                "InteractDoor_PostBridge",
                &[Opener::Gate("InteractSwitch_01")],
            ),
            ("InteractDoor_Thorpe", &[Opener::Fight("EncounterBoss_00")]),
            ("InteractGlyph_00a", &[Opener::Gate("InteractGlyph_00a")]),
            ("InteractGlyph_00b", &[Opener::Gate("InteractGlyph_00b")]),
            (
                "InteractGlyph_01",
                &[
                    Opener::Gate("InteractDoor_04c"),
                    Opener::Gate("InteractGlyph_01"),
                ],
            ),
            ("InteractObelisk_00", &[Opener::Gate("InteractObelisk_00")]),
            ("InteractObelisk_01", &[Opener::Gate("InteractObelisk_01")]),
            (
                "InteractPortalArt_00",
                &[Opener::Gate("InteractPortalArt_00")],
            ),
            (
                "InteractSwitch_00",
                &[
                    Opener::Gate("InteractSwitch_00"),
                    Opener::Fight("EncounterObelisk_00"),
                ],
            ),
            ("InteractSwitch_01", &[Opener::Gate("InteractSwitch_01")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/season_trial_01.dynamicslice",
        &[
            ("BridgeBossSide", &[Opener::Gate("BridgeBossSide")]),
            ("BridgePlayerSide", &[Opener::Gate("BridgePlayerSide")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/shatteredobeliskdungeon.dynamicslice",
        &[
            (
                "BarrierObeliskStairs",
                &[Opener::Fight("EncounterObeliskStairs")],
            ),
            ("BossArenaBlocker01a", &[Opener::Fight("EncounterBoss")]),
            ("BossArenaBlocker02a", &[Opener::Fight("EncounterBoss")]),
            ("BossArenaBlocker02b", &[Opener::Fight("EncounterBoss")]),
            ("BossArenaBlockerInivs", &[Opener::Fight("EncounterBoss")]),
            ("BossArenaBlockerRubble", &[Opener::Fight("EncounterBoss")]),
            (
                "DoorAmpitheaterExit",
                &[Opener::Gate("DoorAmpitheaterExit")],
            ),
            (
                "DoorBoss",
                &[Opener::Gate("LockBossDoor"), Opener::Gate("DoorBoss")],
            ),
            ("DoorBossHall", &[Opener::Gate("DoorBossHall")]),
            (
                "DoorBossObelisk",
                &[
                    Opener::Gate("DoorBossObelisk"),
                    Opener::Fight("EncounterCryptDoor"),
                ],
            ),
            ("DoorSealedChamber", &[Opener::Gate("DoorSealedChamber")]),
            (
                "LockBossDoor",
                &[Opener::Gate("LockBossDoor"), Opener::Gate("DoorBoss")],
            ),
            (
                "ObeliskStatusEffect01",
                &[Opener::Gate("ObeliskStatusEffect01")],
            ),
            (
                "ObeliskStatusEffect02",
                &[
                    Opener::Gate("ObeliskStatusEffect01"),
                    Opener::Gate("ObeliskStatusEffect02"),
                ],
            ),
            (
                "ObeliskStatusEffect03",
                &[
                    Opener::Gate("ObeliskStatusEffect01"),
                    Opener::Gate("ObeliskStatusEffect02"),
                ],
            ),
            (
                "ObeliskStatusEffect04",
                &[Opener::Gate("ObeliskStatusEffect04")],
            ),
            ("PortalStoneArt", &[Opener::Gate("PortalStoneArt")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/shattermtn00dungeon.dynamicslice",
        &[
            (
                "BlockerBasilicaAlter",
                &[Opener::Fight("EncounterBasilicaAlter")],
            ),
            (
                "BlockerBasilicaEntry",
                &[Opener::Fight("EncounterBasilicaHall")],
            ),
            (
                "BlockerBasilicaExit",
                &[Opener::Fight("EncounterBasilicaIsabella")],
            ),
            ("BlockerCellarExit", &[Opener::Fight("EncounterCellar")]),
            (
                "BlockerCity",
                &[
                    Opener::Gate("BlockerCity"),
                    Opener::Fight("EncounterCorruptedMine"),
                ],
            ),
            (
                "BlockerCityStairs",
                &[Opener::Fight("EncounterCorruptedMine")],
            ),
            ("BlockerGateTower", &[Opener::Fight("EncounterTowerAmbush")]),
            (
                "BlockerTowerStairs",
                &[Opener::Fight("EncounterCorruptedSpriggan")],
            ),
            (
                "BlockerVoidDestroyer01",
                &[Opener::Gate("BlockerVoidDestroyer01")],
            ),
            (
                "BlockerVoidDestroyer02",
                &[Opener::Gate("BlockerVoidDestroyer02")],
            ),
            (
                "BlockerVoidDestroyer03",
                &[Opener::Gate("BlockerVoidDestroyer03")],
            ),
            (
                "BridgeBasilicaExitFogWall",
                &[Opener::Fight("EncounterBasilicaIsabella")],
            ),
            (
                "BridgeBasilicaFogWall",
                &[Opener::Fight("EncounterBasilicaIsabella")],
            ),
            ("BridgeNaga", &[Opener::Gate("BridgeNaga")]),
            ("BridgeThrone", &[Opener::Fight("EncounterThroneIsabella")]),
            (
                "GateBasilica",
                &[
                    Opener::Gate("GateBasilica"),
                    Opener::Fight("EncounterBasilicaHall"),
                ],
            ),
            ("GateCellar", &[Opener::Gate("GateCellar")]),
            ("GateCity", &[Opener::Gate("BlockerCity")]),
            (
                "GateEntry",
                &[
                    Opener::Gate("GateEntry"),
                    Opener::Fight("EncounterGateMadness"),
                ],
            ),
            (
                "GateTower",
                &[
                    Opener::Fight("EncounterTowerAmbush"),
                    Opener::Gate("GateTower"),
                    Opener::Fight("EncounterGateMadness"),
                ],
            ),
            ("PortalStoneArt", &[Opener::Gate("PortalStoneArt")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/trial_season_04.dynamicslice",
        &[
            ("BossFogWall", &[Opener::Gate("BossFogWall")]),
            ("QuestRoomGate", &[Opener::Gate("BossFogWall")]),
        ],
    ),
    (
        "slices/dungeon/levelscripts/trialseason04q02.dynamicslice",
        &[(
            "Fogwall_Arena",
            &[Opener::Fight("Enc_Quest_Season_04_Daichi_Daily")],
        )],
    ),
    (
        "slices/dungeon/levelscripts/trialseason04q06.dynamicslice",
        &[
            (
                "Bridge",
                &[
                    Opener::Gate("Bridge"),
                    Opener::Fight("Enc_Quest_Season_04_Mordred_Daily"),
                ],
            ),
            (
                "Fogwall_Arena",
                &[Opener::Fight("Enc_Quest_Season_04_Mordred_Daily")],
            ),
        ],
    ),
    (
        "slices/dungeon/nihilogreatcleave/leviathanscript.dynamicslice",
        &[("BossFogwall", &[Opener::Fight("EncounterBoss")])],
    ),
    (
        "slices/dungeon/questvarlaam/varlaamscript.dynamicslice",
        &[("BossGate", &[Opener::Fight("EncounterVarlaam")])],
    ),
    (
        "slices/dungeon/wolfdunwood/wolfscript.dynamicslice",
        &[
            ("BossGate", &[Opener::Gate("BossGate")]),
            ("PillarSlice", &[Opener::Gate("PillarSlice")]),
        ],
    ),
    (
        "slices/dungeon/yonascave/yonasscript.dynamicslice",
        &[("BossFogwall", &[Opener::Fight("EncounterBoss")])],
    ),
];

/// What opened the gate `gate` of the level script slice `script`; nothing for one no capture
/// shows.
pub fn openers_of(script: &str, gate: &str) -> &'static [Opener] {
    let find = || {
        let level = GATE_OPENERS.binary_search_by_key(&script, |(slice, _)| slice);
        let gates = GATE_OPENERS[level.ok()?].1;
        let at = gates.binary_search_by_key(&gate, |(name, _)| name);
        Some(gates[at.ok()?].1)
    };
    find().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gate_of_the_table_gives_its_openers() {
        assert!(GATE_OPENERS.is_sorted_by_key(|(slice, _)| slice));
        for (slice, gates) in GATE_OPENERS {
            assert!(gates.is_sorted_by_key(|(gate, _)| gate), "{slice}");
            for (gate, openers) in *gates {
                assert!(!openers.is_empty(), "{slice} {gate}");
                assert_eq!(openers_of(slice, gate), *openers);
            }
        }
    }

    #[test]
    fn a_gate_that_no_capture_shows_has_no_opener() {
        let (slice, _) = GATE_OPENERS[0];
        assert!(openers_of(slice, "").is_empty());
        assert!(openers_of("", "").is_empty());
    }
}
