// SPDX-License-Identifier: AGPL-3.0-or-later
//! `CooldownTimersComponentReplicatedState` (type 2932, own player component 45): the running
//! ability and consumable cooldowns (xp-potion-exit note, section 2.3; ability-use-wire note), the
//! shop purchase cooldowns and the next resets (proof `quest-recheck/wire-2932-2938.md`, section 1;
//! constructor `FUN_1466f4f60`).
//!
//! Slot 0 children 0 to 2 (`cdmap1` to `cdmap3`) are the cooldowns of the abilities used with
//! ability key 1, 2 and 3: a map by the CRC-32 of the lowercase ability id to the end and the
//! start of its cooldown (µs since 2000-01-01, the server clock). Retail sends each map whole at
//! the login (every mapped ability, `(1, 1)`), then one changed entry at each cast; it never
//! removes an entry (the client reads the end). Child 3 (`ccdmap`) is a list in the full form;
//! each entry names the consumable, the end of its cooldown, the cooldown group and the
//! consumable that started the group's cooldown. Retail sends the whole list after a potion and
//! an empty list when the tutorial ends.
//!
//! Child 4 (`gencds`) is a list of the shop purchase cooldowns ([`GeneralCooldown`]), children 5
//! and 6 (`nextDailyCooldown`, `nextWeeklyCooldown`) the next daily and weekly reset (Unix ns).
//! Retail sends them with the whole own card, child 4 only when the character has an entry (336
//! of 859 ledgers), and children 5 and 6 alone at the daily reset
//! (`race_announcements_at_server_reset` 81.571 s). No retail body has child 4 in the delta form
//! (0 of 176,045 members): a delta of it is [`MessageError::Unsized`].

use crate::abilities::MAX_MAPPED_SLOTS;
use crate::items::{FULL_FORM, FullList};
use crate::keyed_list::{self, MapChange};
use crate::slots::{SLOT_0, children_mask, read_slot_0, write_children};
use crate::wire::{MessageError, Reader, Writer};

/// Type index of `CooldownTimersComponentReplicatedState`.
pub const COOLDOWNS_TYPE_INDEX: u64 = 2932;
/// The own player component of the cooldowns.
pub const COOLDOWNS_COMPONENT: u64 = 45;

/// The `count` of every retail `gencds` entry (Observed: 184,525 of 184,525 entries over the
/// capture index); what it counts is Unknown.
pub const RETAIL_GENERAL_COUNT: u32 = 1;

/// Children of slot 0: `cdmap1` to `cdmap3`, `ccdmap`, `gencds`, `nextDailyCooldown` and
/// `nextWeeklyCooldown`.
const CHILDREN: u8 = 7;
/// `ccdmap`.
const CONSUMABLES_CHILD: u8 = 3;
/// `gencds`.
const GENERAL_CHILD: u8 = 4;
/// `nextDailyCooldown`.
const NEXT_DAILY_CHILD: u8 = 5;
/// `nextWeeklyCooldown`.
const NEXT_WEEKLY_CHILD: u8 = 6;
/// The byte an ability map delta entry without a version or a value is refused with: retail
/// never removes an ability cooldown.
const NO_ABILITY_VALUE: u8 = 0;

/// One ability cooldown of a key's map (20 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbilityCooldown {
    /// CRC-32 of the lowercase ability id.
    pub ability: u32,
    /// When it ends: µs since 2000-01-01.
    pub end_us: u64,
    /// When it started (the cast): µs since 2000-01-01.
    pub start_us: u64,
}

impl AbilityCooldown {
    fn read_value(ability: u32, reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            ability,
            end_us: reader.u64()?,
            start_us: reader.u64()?,
        })
    }

    fn write_value(&self, writer: &mut Writer) {
        writer.u64(self.end_us).u64(self.start_us);
    }
}

/// One changed entry of a key's map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CooldownChange {
    /// The entry.
    pub cooldown: AbilityCooldown,
    /// Its version (retail: a count of the map's changes, Inferred).
    pub version: u64,
}

/// A key's cooldown map, whole or as changed entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CooldownMap {
    /// The whole map.
    Full(FullList<AbilityCooldown>),
    /// Changed entries.
    Changes(Vec<CooldownChange>),
}

impl CooldownMap {
    /// Reads a map; its delta form is the keyed map delta ([`keyed_list`]) whose every entry
    /// carries a version and a value.
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        if Reader::new(reader.rest()).wide_prefixed()? == FULL_FORM {
            return FullList::read(reader, |reader| {
                let ability = reader.u32()?;
                AbilityCooldown::read_value(ability, reader)
            })
            .map(Self::Full);
        }
        keyed_list::read_changes::<u32, _>(reader, |reader| AbilityCooldown::read_value(0, reader))?
            .into_iter()
            .map(|change| match change {
                MapChange {
                    key,
                    version: Some(version),
                    value: Some(cooldown),
                } => Ok(CooldownChange {
                    cooldown: AbilityCooldown {
                        ability: key,
                        ..cooldown
                    },
                    version,
                }),
                _ => Err(MessageError::Unsized {
                    field: FIELD,
                    byte: NO_ABILITY_VALUE,
                }),
            })
            .collect::<Result<_, _>>()
            .map(Self::Changes)
    }

    fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        match self {
            Self::Full(list) => list.write(writer, |writer, cooldown| {
                writer.u32(cooldown.ability);
                cooldown.write_value(writer);
                Ok(())
            }),
            Self::Changes(changes) => {
                let entries: Vec<MapChange<u32, AbilityCooldown>> = changes
                    .iter()
                    .map(|change| MapChange {
                        key: change.cooldown.ability,
                        version: Some(change.version),
                        value: Some(change.cooldown),
                    })
                    .collect();
                keyed_list::write_changes(writer, &entries, |writer, cooldown| {
                    cooldown.write_value(writer);
                    Ok(())
                })
            }
        }
    }
}
const FIELD: &str = "cooldowns";

/// One running consumable cooldown (20 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsumableCooldown {
    /// CRC-32 of the lowercase consumable id.
    pub consumable: u32,
    /// When it ends: µs since 2000-01-01.
    pub end_us: u64,
    /// CRC-32 of the lowercase cooldown id (the group of consumables that share it).
    pub group: u32,
    /// CRC-32 of the lowercase id of the consumable whose use started the group's cooldown
    /// (Inferred: `opr_match_4` 877.302 s lists two consumables of group `3be0a54a`, both naming
    /// `1c62824d`; 963 distinct retail entries name another consumable than their own, and an
    /// entry with no running cooldown is all zero after its consumable, 108.183 s).
    pub started_by: u32,
}

impl ConsumableCooldown {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            consumable: reader.u32()?,
            end_us: reader.u64()?,
            group: reader.u32()?,
            started_by: reader.u32()?,
        })
    }

    fn write(&self, writer: &mut Writer) {
        writer
            .u32(self.consumable)
            .u64(self.end_us)
            .u32(self.group)
            .u32(self.started_by);
    }
}

/// One shop purchase cooldown of `gencds` (16 bytes; proof `quest-recheck/wire-2932-2938.md`,
/// section 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GeneralCooldown {
    /// CRC-32 of the lowercase `ConversionID` of the `ItemCurrencyConversionData` row (103 of
    /// the 120 retail ids match a faction or event shop row).
    pub offer: u32,
    /// [`RETAIL_GENERAL_COUNT`] in every retail entry.
    pub count: u32,
    /// When the purchase's cooldown ends, Unix ns (Inferred; every retail end is before its
    /// record time).
    pub end_ns: u64,
}

impl GeneralCooldown {
    fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        Ok(Self {
            offer: reader.u32()?,
            count: reader.u32()?,
            end_ns: reader.u64()?,
        })
    }

    fn write(&self, writer: &mut Writer) {
        writer.u32(self.offer).u32(self.count).u64(self.end_ns);
    }
}

/// The cooldowns state; `None` sends no change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CooldownsState {
    /// The ability cooldown map of each ability key (`cdmap1` to `cdmap3`).
    pub keys: [Option<CooldownMap>; MAX_MAPPED_SLOTS],
    /// The consumable cooldowns.
    pub consumables: Option<FullList<ConsumableCooldown>>,
    /// The shop purchase cooldowns (`gencds`).
    pub general: Option<FullList<GeneralCooldown>>,
    /// The next daily reset, Unix ns (`nextDailyCooldown`).
    pub next_daily_ns: Option<u64>,
    /// The next weekly reset, Unix ns (`nextWeeklyCooldown`).
    pub next_weekly_ns: Option<u64>,
}

impl CooldownsState {
    /// Reads the state from the bundle path.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when the body ends early, an ability map delta removes an entry,
    /// or `gencds` is a delta.
    pub fn read(reader: &mut Reader<'_>) -> Result<Self, MessageError> {
        let mut state = Self::default();
        read_slot_0(reader, FIELD, CHILDREN, |reader, child| {
            match child {
                CONSUMABLES_CHILD => {
                    state.consumables = Some(FullList::read(reader, ConsumableCooldown::read)?);
                }
                GENERAL_CHILD => {
                    state.general = Some(FullList::read(reader, GeneralCooldown::read)?);
                }
                NEXT_DAILY_CHILD => state.next_daily_ns = Some(reader.u64()?),
                NEXT_WEEKLY_CHILD => state.next_weekly_ns = Some(reader.u64()?),
                key => {
                    if let Some(map) = state.keys.get_mut(usize::from(key)) {
                        *map = Some(CooldownMap::read(reader)?);
                    }
                }
            }
            Ok(())
        })?;
        Ok(state)
    }

    /// Writes the state.
    ///
    /// # Errors
    ///
    /// Returns [`MessageError`] when a list cannot be written.
    pub fn write(&self, writer: &mut Writer) -> Result<(), MessageError> {
        let mut present = [false; CHILDREN as usize];
        for (child, key) in present.iter_mut().zip(&self.keys) {
            *child = key.is_some();
        }
        present[usize::from(CONSUMABLES_CHILD)] = self.consumables.is_some();
        present[usize::from(GENERAL_CHILD)] = self.general.is_some();
        present[usize::from(NEXT_DAILY_CHILD)] = self.next_daily_ns.is_some();
        present[usize::from(NEXT_WEEKLY_CHILD)] = self.next_weekly_ns.is_some();
        let children = children_mask(&present);
        if children == 0 {
            writer.u8(0);
            return Ok(());
        }
        writer.u8(SLOT_0);
        write_children(writer, children, CHILDREN, |writer, child| match child {
            CONSUMABLES_CHILD => self.consumables.as_ref().map_or(Ok(()), |list| {
                list.write(writer, |writer, cooldown| {
                    cooldown.write(writer);
                    Ok(())
                })
            }),
            GENERAL_CHILD => self.general.as_ref().map_or(Ok(()), |list| {
                list.write(writer, |writer, cooldown| {
                    cooldown.write(writer);
                    Ok(())
                })
            }),
            NEXT_DAILY_CHILD | NEXT_WEEKLY_CHILD => {
                let next = if child == NEXT_DAILY_CHILD {
                    self.next_daily_ns
                } else {
                    self.next_weekly_ns
                };
                if let Some(next) = next {
                    writer.u64(next);
                }
                Ok(())
            }
            key => self
                .keys
                .get(usize::from(key))
                .and_then(Option::as_ref)
                .map_or(Ok(()), |map| map.write(writer)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gear::tests::hex;

    /// Retail after the potion (xp-potion-exit note, section 2.3).
    const RETAIL: [u8; 25] = [
        0x01, 0x08, 0x00, 0x01, 0xb6, 0xd7, 0x01, 0x57, 0x31, 0x5d, 0x70, 0x00, 0x03, 0x01, 0x30,
        0x0c, 0x2a, 0x3e, 0x84, 0x3b, 0xe0, 0xa5, 0x4a, 0x57, 0x31,
    ];

    #[test]
    fn the_retail_potion_cooldown_reads_and_writes_the_same_bytes() {
        let mut body = RETAIL.to_vec();
        body.extend([0x5d, 0x70]);
        let mut reader = Reader::new(&body);
        let state = CooldownsState::read(&mut reader).expect("read");
        reader.finish().expect("whole");
        assert_eq!(
            state.consumables.as_ref().map(|list| list.elements.clone()),
            Some(vec![ConsumableCooldown {
                consumable: 0x5731_5d70,
                end_us: 0x0003_0130_0c2a_3e84,
                group: 0x3be0_a54a,
                started_by: 0x5731_5d70,
            }])
        );
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), body);
        let mut writer = Writer::new();
        CooldownsState::default().write(&mut writer).expect("write");
        assert_eq!(writer.finish(), [0]);
    }

    /// Retail Sacred Ground on ability key 1 (`general-other-01` 79.792 s, ability-use-wire
    /// note): one changed entry of `cdmap1`.
    const RETAIL_CAST: [u8; 27] = [
        0x01, 0x01, 0x01, 0x01, 0x50, 0x9e, 0xcd, 0x28, 0x01, 0xb5, 0x18, 0x00, 0x03, 0x01, 0xaf,
        0xd8, 0x9e, 0x79, 0x03, 0x00, 0x03, 0x01, 0xaf, 0xd7, 0x90, 0x7b, 0xd3,
    ];

    #[test]
    fn the_retail_ability_cooldown_reads_and_writes_the_same_bytes() {
        let mut reader = Reader::new(&RETAIL_CAST);
        let state = CooldownsState::read(&mut reader).expect("read");
        reader.finish().expect("whole");
        let Some(CooldownMap::Changes(changes)) = &state.keys[0] else {
            panic!("a change of cdmap1: {state:?}");
        };
        let change = changes[0];
        assert_eq!(
            change.cooldown.ability, 0x509e_cd28,
            "Ability_Lifestaff_SacredGround"
        );
        assert_eq!(change.cooldown.end_us, 846_279_695_300_867);
        assert_eq!(change.cooldown.start_us, 846_279_677_606_867);
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), RETAIL_CAST);
    }

    #[test]
    fn a_whole_map_and_the_consumables_round_trip() {
        let state = CooldownsState {
            keys: [
                None,
                Some(CooldownMap::Full(FullList::first(vec![AbilityCooldown {
                    ability: 7,
                    end_us: 1,
                    start_us: 1,
                }]))),
                None,
            ],
            consumables: Some(FullList::first(Vec::new())),
            ..CooldownsState::default()
        };
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        let bytes = writer.finish();
        let mut reader = Reader::new(&bytes);
        assert_eq!(CooldownsState::read(&mut reader).expect("read"), state);
        reader.finish().expect("whole");
    }

    fn round_trip(body: &[u8]) -> CooldownsState {
        let mut reader = Reader::new(body);
        let state = CooldownsState::read(&mut reader).expect("read");
        reader.finish().expect("whole");
        let mut writer = Writer::new();
        state.write(&mut writer).expect("write");
        assert_eq!(writer.finish(), body);
        state
    }

    /// Retail `race_announcements_at_server_reset` 81.571 s (record 2026-07-04 02:59:59.536
    /// UTC): at the daily reset, children 5 and 6 alone with the new resets.
    const RETAIL_RESET_PUSH: &str = "016018bf4581a4f95a5418bfe2aac797a4f0";

    #[test]
    fn the_retail_reset_push_reads_and_writes_the_same_bytes() {
        let state = round_trip(&hex(RETAIL_RESET_PUSH));
        assert_eq!(
            state,
            CooldownsState {
                // 2026-07-05 03:00:00.583 UTC and Tuesday 2026-07-07 03:00:00.583 UTC.
                next_daily_ns: Some(1_783_220_400_582_908_500),
                next_weekly_ns: Some(1_783_393_200_582_927_600),
                ..CooldownsState::default()
            }
        );
    }

    /// Retail `Refining_smelter` 0.460 s: the tail of the login body, children 4 to 6. The slot
    /// and child bytes `01 70` are ours: the retail body also had children 0 to 2.
    const RETAIL_LOGIN_TAIL: &str = "017000010501fdffc43d0000000117909d49dc78298418bc82487438a054\
        18bdbc9ab9764da0";

    #[test]
    fn the_retail_login_general_cooldowns_and_resets_round_trip() {
        const VERSION: u64 = 5;
        let state = round_trip(&hex(RETAIL_LOGIN_TAIL));
        assert_eq!(
            state.general,
            Some(FullList {
                version: Some(VERSION),
                elements: vec![GeneralCooldown {
                    // `S_ChromaticSeal`.
                    offer: 0xfdff_c43d,
                    count: RETAIL_GENERAL_COUNT,
                    end_ns: 1_698_030_000_075_712_900,
                }],
            })
        );
        assert_eq!(state.next_daily_ns, Some(1_782_442_800_230_998_100));
        assert_eq!(state.next_weekly_ns, Some(1_782_788_400_231_108_000));
        assert!(state.keys.iter().all(Option::is_none) && state.consumables.is_none());
    }

    #[test]
    fn a_delta_of_the_general_cooldowns_is_unsized() {
        // Child 4 alone, one delta entry: no retail body has it.
        assert!(matches!(
            CooldownsState::read(&mut Reader::new(&hex(
                "01100101fdffc43d01050000000117909d49dc782984"
            ))),
            Err(MessageError::Unsized { .. })
        ));
    }

    /// Retail `opr_match_4` 877.302 s: the whole `ccdmap` with two consumables of group
    /// `3be0a54a`, both started by `1c62824d`.
    const RETAIL_SHARED_GROUP: &str = "01080001df460302505c99690002f7dd240c4e693be0a54a1c62824d\
        1c62824d0002f7dd243ddfdb3be0a54a1c62824d";
    /// Retail `opr_match_4` 108.183 s: the `ccdmap` of the login body, two entries with no
    /// running cooldown. The slot and child bytes `01 08` are ours: the retail body also had
    /// children 0 to 2.
    const RETAIL_ZEROED: &str = "01080001a34602505c996900000000000000000000000000000000\
        2d7660be00000000000000000000000000000000";

    #[test]
    fn a_retail_consumable_list_with_a_shared_group_round_trips() {
        const SHARED_VERSION: u64 = 26_847;
        const STARTER: u32 = 0x1c62_824d;
        const GROUP: u32 = 0x3be0_a54a;
        let shared = round_trip(&hex(RETAIL_SHARED_GROUP));
        assert_eq!(
            shared.consumables,
            Some(FullList {
                version: Some(SHARED_VERSION),
                elements: vec![
                    ConsumableCooldown {
                        consumable: 0x505c_9969,
                        end_us: 835_479_118_040_681,
                        group: GROUP,
                        started_by: STARTER,
                    },
                    ConsumableCooldown {
                        consumable: STARTER,
                        end_us: 835_479_121_289_179,
                        group: GROUP,
                        started_by: STARTER,
                    },
                ],
            })
        );
        let zeroed = round_trip(&hex(RETAIL_ZEROED));
        let entries = zeroed.consumables.expect("ccdmap").elements;
        assert_eq!(
            entries[0],
            ConsumableCooldown {
                consumable: 0x505c_9969,
                end_us: 0,
                group: 0,
                started_by: 0,
            }
        );
        assert_eq!(entries.len(), 2);
    }
}
