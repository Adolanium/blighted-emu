// SPDX-License-Identifier: AGPL-3.0-or-later
//! The interact tags of the level objects a player can interact with (finding "task
//! interact"), by the facet entity an interaction request names. An object's tags come from its
//! slice (`m_interactTagString`, the world file's interact tags) and from its gatherable variant
//! (`VariationData` `InteractTag`, the quest objects `IO_*`). A gather of a region gatherable
//! point, which has no slice, has the tags of its gatherable's variants (the Gawain crown
//! `MB_MSQ2_DefeatGawain_Crown` of `12A_MSQ_24_DefeatGawain`). A level object whose slice and
//! variant set no tag has none: Observed, the glyph lock capital
//! `c28bf2b0-cf9b-9168-ed8f-4a482005f421` (`lore_glyphtablet_ancientruins_13_19`) has no
//! `VariationData` and no variant name, and the client's interact check (`FUN_1435c3ed0`) reads
//! the tag of the object's own interact component. A `TaskInteract` task counts an
//! interact whose tag matches its `InteractTag`.
//!
//! A variant with `InteractOnlyOnQuest` (1,378 rows of build 25810808: the lighthouse lure
//! `0513_LighthouseLure`, the powder kegs `0511_PowderkegA`) gates its object's interact on its
//! tag ([`InteractTags::quest_gate`]). Observed (client, finding 2026-11-13 "gather progress and
//! quest interacts"): the interact check `FUN_1435c3ed0` asks, for an interact whose tag CRC
//! (component offset 0x3e0) is set and whose `m_interactOnlyOnQuest` (0x3e4) is on, whether an
//! active objective task holds the tag, and refuses the interact when none does; each objective
//! task answers for its own `InteractTag` while it is active (`DeactivateTask`, `FUN_143ad40d0`).
//! The flag is the variant's, not its gatherable's: 18 gatherables have variants with and without
//! it (`1204_CorruptedNoduleA`).

use std::collections::{HashMap, HashSet};

use nw_formats::objectstream::lowercase_crc32;

use crate::Tables;
use crate::gathering::{FACET_FREE_BITS, capital_key};

/// The interact tag a gatherable variant sets and whether its object's interact waits for a
/// quest that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantTag {
    /// `InteractTag`.
    pub tag: String,
    /// `InteractOnlyOnQuest`: only a player with an active objective task whose `InteractTag` is
    /// this tag may interact.
    pub only_on_quest: bool,
}

/// A world position: x, y and z in metres.
pub type Place = [f32; 3];

/// The interact tags of the level objects, by object key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InteractTags {
    by_key: HashMap<u64, Vec<String>>,
    /// The level objects whose slice and variant set no tag, by object key.
    untagged: HashSet<u64>,
    /// The place of each tagged object, by object key ([`Self::with_places`]).
    places: HashMap<u64, Place>,
    /// The tag an object's interact waits for, by object key: its variant's when the variant is
    /// only on quest.
    quest_gates: HashMap<u64, String>,
    /// The tags of the variants of each gatherable, by the CRC-32 of its lowercase
    /// `GatherableEntryID`.
    by_gatherable: HashMap<u32, Vec<String>>,
    /// The tags of the variants of each gatherable that are only on quest.
    gatherable_gates: HashMap<u32, Vec<String>>,
    /// The gatherables with a tagged variant that is not only on quest: a gather of one of their
    /// objects whose variant is not known waits for no quest.
    gatherables_open: HashSet<u32>,
}

/// The variant tag of `row`: its `InteractTag`, if any.
fn variant_tag(row: &crate::generated::VariationData) -> Option<VariantTag> {
    let tag = row.interact_tag.clone().filter(|tag| !tag.is_empty())?;
    Some(VariantTag {
        tag,
        only_on_quest: row.interact_only_on_quest == Some(true),
    })
}

/// The variant tag of each `VariationData` row that has one and a `GatherableEntryID`: the
/// CRC-32 of the lowercase entry id and the tag.
pub fn gatherable_tags(tables: &Tables) -> Vec<(u32, VariantTag)> {
    tables
        .variation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| {
            let tag = variant_tag(row)?;
            let entry = row
                .gatherable_entry_id
                .as_deref()
                .filter(|id| !id.is_empty())?;
            Some((lowercase_crc32(entry), tag))
        })
        .collect()
}

/// The `MarkerCreatureTypeOverride` of a variant whose object weapon hits break (with
/// `ForceDisplayHealthBar`: the vines of `99A_MSQ_01_LearnSoulwardens`, the gongs of
/// `PuzzleMSQGong`).
const DAMAGEABLE_MARKER: &str = "DamageableGatherable";

/// The quest tags of the damageable gatherables: for each gatherable (lowercase
/// `GatherableEntryID`) with a variant that is only on quest and marked
/// [`DAMAGEABLE_MARKER`], the tags of those variants. A weapon hit breaks such an object for a
/// player while an active objective task names one of them (Observed: retail
/// `99a_msq_01_learnsoulwardens` 100.999 s, 123.616 s and the fake vines of the other plaques:
/// each hit at an `IO_99A_MSQ_01_0*_Vines_Fake` object put it in the loot tracker as looted with
/// that tag, while only the hidden `TaskTriggerArea` of its plaque, `TriggerVol_MSQ_DummyTask`,
/// named the tag; no task counts the game event of the plaques 1, 2 and 4).
pub fn damageable_quest_tags(tables: &Tables) -> HashMap<String, Vec<String>> {
    damageable_quest_tags_of(
        tables
            .variation_data
            .iter()
            .flat_map(|table| &table.rows)
            .map(|row| {
                (
                    row.gatherable_entry_id.as_deref(),
                    row.marker_creature_type_override.as_deref(),
                    variant_tag(row),
                )
            }),
    )
}

/// [`damageable_quest_tags`] of `variants` (`GatherableEntryID`, `MarkerCreatureTypeOverride`,
/// variant tag).
fn damageable_quest_tags_of<'a>(
    variants: impl IntoIterator<Item = (Option<&'a str>, Option<&'a str>, Option<VariantTag>)>,
) -> HashMap<String, Vec<String>> {
    let mut tags: HashMap<String, Vec<String>> = HashMap::new();
    for (gatherable, marker, variant) in variants {
        let (Some(gatherable), Some(variant)) = (gatherable.filter(|id| !id.is_empty()), variant)
        else {
            continue;
        };
        let damageable =
            marker.is_some_and(|marker| marker.eq_ignore_ascii_case(DAMAGEABLE_MARKER));
        if !damageable || !variant.only_on_quest {
            continue;
        }
        let known = tags.entry(gatherable.to_lowercase()).or_default();
        if !known.contains(&variant.tag) {
            known.push(variant.tag);
        }
    }
    tags
}

/// The variant tag of each `VariationData` row that has one, by lowercase `VariantID`.
pub fn variant_tags(tables: &Tables) -> HashMap<String, VariantTag> {
    tables
        .variation_data
        .iter()
        .flat_map(|table| &table.rows)
        .filter_map(|row| Some((row.variant_id.clone()?.to_lowercase(), variant_tag(row)?)))
        .collect()
}

impl InteractTags {
    /// The tags of the capitals (GUID text, variant name, slice tags) and the spawned slices
    /// (GDE id, variant name, slice tags), with the tags of their variants in `variants` (by
    /// lowercase variant id). Variant names match in any case.
    pub fn build<'a>(
        variants: &HashMap<String, VariantTag>,
        capitals: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a [String])>,
        spawned: impl IntoIterator<Item = (u64, &'a str, &'a [String])>,
    ) -> Self {
        let of_variant = |variant: Option<&str>| {
            variant.and_then(|variant| variants.get(&variant.to_lowercase()))
        };
        let mut tags = Self::default();
        let capitals = capitals.into_iter().filter_map(|(guid, variant, slice)| {
            Some((capital_key(guid)?, of_variant(variant), slice))
        });
        let spawned = spawned
            .into_iter()
            .map(|(id, variant, slice)| (id & !FACET_FREE_BITS, of_variant(Some(variant)), slice));
        for (key, variant, slice) in capitals.chain(spawned) {
            let mut own = slice.to_vec();
            if let Some(variant) = variant {
                if !own.contains(&variant.tag) {
                    own.push(variant.tag.clone());
                }
                if variant.only_on_quest {
                    tags.quest_gates.insert(key, variant.tag.clone());
                }
            }
            if own.is_empty() {
                tags.untagged.insert(key);
            } else {
                tags.by_key.insert(key, own);
            }
        }
        tags
    }

    /// The same tags, and `gatherables` (the CRC-32 of a lowercase `GatherableEntryID` and a
    /// variant's tag, [`gatherable_tags`]) for the gathers of objects without tags of their own.
    #[must_use]
    pub fn with_gatherables(
        mut self,
        gatherables: impl IntoIterator<Item = (u32, VariantTag)>,
    ) -> Self {
        for (gatherable, variant) in gatherables {
            if variant.only_on_quest {
                let gates = self.gatherable_gates.entry(gatherable).or_default();
                if !gates.contains(&variant.tag) {
                    gates.push(variant.tag.clone());
                }
            } else {
                self.gatherables_open.insert(gatherable);
            }
            let tags = self.by_gatherable.entry(gatherable).or_default();
            if !tags.contains(&variant.tag) {
                tags.push(variant.tag);
            }
        }
        self
    }

    /// The same tags, and the places of the tagged objects among the capitals (GUID text,
    /// place) and the spawned slices (GDE id, place), for [`Self::nearest_with`].
    #[must_use]
    pub fn with_places<'a>(
        mut self,
        capitals: impl IntoIterator<Item = (&'a str, Place)>,
        spawned: impl IntoIterator<Item = (u64, Place)>,
    ) -> Self {
        let capitals = capitals
            .into_iter()
            .filter_map(|(guid, place)| Some((capital_key(guid)?, place)));
        let spawned = spawned
            .into_iter()
            .map(|(id, place)| (id & !FACET_FREE_BITS, place));
        for (key, place) in capitals.chain(spawned) {
            if self.by_key.contains_key(&key) {
                self.places.insert(key, place);
            }
        }
        self
    }

    /// The object key and place of the object with tag `tag` (any case) nearest to `to`, among
    /// the objects with a known place; on a tie, the lowest key.
    pub fn nearest_with(&self, tag: &str, to: Place) -> Option<(u64, Place)> {
        let distance = |place: &Place| {
            place
                .iter()
                .zip(to)
                .map(|(axis, from)| (axis - from).powi(2))
                .sum::<f32>()
        };
        self.by_key
            .iter()
            .filter(|(_, tags)| tags.iter().any(|known| known.eq_ignore_ascii_case(tag)))
            .filter_map(|(key, _)| Some((*key, *self.places.get(key)?)))
            .min_by(|(left_key, left), (right_key, right)| {
                distance(left)
                    .total_cmp(&distance(right))
                    .then(left_key.cmp(right_key))
            })
    }

    /// The interact tags of an interaction with the object of facet entity `facet`: its own,
    /// none for a level object without tags, else those of the gatherable it gathers, if any.
    pub fn of_interaction(&self, facet: u64, gatherable: Option<u32>) -> &[String] {
        let own = self.of(facet);
        if !own.is_empty() || self.is_untagged(facet) {
            return own;
        }
        gatherable
            .and_then(|gatherable| self.by_gatherable.get(&gatherable))
            .map_or(&[], Vec::as_slice)
    }

    /// The tags of which an active objective task of the player must hold one for an
    /// interaction with the object of facet entity `facet` (gathering `gatherable`); empty for an
    /// interact that waits for no quest. An object with tags of its own waits for its variant's
    /// tag when that variant is only on quest, a level object without tags waits for none.
    /// Inferred: another object (a region gatherable point, whose variant is not known) waits
    /// for the tags of its gatherable's variants only when every tagged variant of that
    /// gatherable is only on quest.
    pub fn quest_gate(&self, facet: u64, gatherable: Option<u32>) -> &[String] {
        let key = facet & !FACET_FREE_BITS;
        if self.by_key.contains_key(&key) || self.untagged.contains(&key) {
            return self.quest_gates.get(&key).map_or(&[], std::slice::from_ref);
        }
        gatherable
            .filter(|gatherable| !self.gatherables_open.contains(gatherable))
            .and_then(|gatherable| self.gatherable_gates.get(&gatherable))
            .map_or(&[], Vec::as_slice)
    }

    /// Whether an object or a gatherable variant of the level carries tag `tag` (any case).
    pub fn knows(&self, tag: &str) -> bool {
        self.by_key
            .values()
            .chain(self.by_gatherable.values())
            .flatten()
            .any(|known| known.eq_ignore_ascii_case(tag))
    }

    /// The gatherables (the CRC-32 of each lowercase `GatherableEntryID`) whose variants set tag
    /// `tag` (any case), lowest first.
    pub fn gatherables_with(&self, tag: &str) -> Vec<u32> {
        let mut found: Vec<u32> = self
            .by_gatherable
            .iter()
            .filter(|(_, tags)| tags.iter().any(|known| known.eq_ignore_ascii_case(tag)))
            .map(|(gatherable, _)| *gatherable)
            .collect();
        found.sort_unstable();
        found
    }

    /// The interact tags the variants of gatherable `gatherable` (the CRC-32 of its lowercase
    /// `GatherableEntryID`) set; empty for a gatherable with none.
    pub fn of_gatherable(&self, gatherable: u32) -> &[String] {
        self.by_gatherable
            .get(&gatherable)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the object with facet entity `facet` is a level object whose slice and variant
    /// set no tag.
    fn is_untagged(&self, facet: u64) -> bool {
        self.untagged.contains(&(facet & !FACET_FREE_BITS))
    }

    /// The interact tags of the object with facet entity `facet`; empty for an object with none.
    pub fn of(&self, facet: u64) -> &[String] {
        self.by_key
            .get(&(facet & !FACET_FREE_BITS))
            .map_or(&[], Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The retail Monarch's Bluffs settlement capital (vault capture 2026-09-27): its storage
    /// interaction names facet entity `0xE0F2_6061_7543_BB93`.
    const SETTLEMENT_GUID: &str = "f7763200-249e-87c4-1784-526151dd3c56";
    const SETTLEMENT_FACET: u64 = 0xE0F2_6061_7543_BB93;
    const JOURNAL_ID: u64 = 0x1234_5678_9abc_def0;

    fn tag_of(tag: &str, only_on_quest: bool) -> VariantTag {
        VariantTag {
            tag: tag.to_owned(),
            only_on_quest,
        }
    }

    #[test]
    fn a_damageable_quest_only_variant_names_its_gatherable_s_quest_tags() {
        // Build 25810808 `VariationData`: `99A_MSQ_01_01_Vines_Fake` (DamageableGatherable,
        // only on quest) and the lighthouse lure (only on quest, no marker).
        const VINES: &str = "99A_MSQ_01_01_Vines_Fake";
        const VINES_TAG: &str = "IO_99A_MSQ_01_01_Vines_Fake";
        const OTHER_MARKER: &str = "Other";
        let tags = damageable_quest_tags_of([
            (
                Some(VINES),
                Some(DAMAGEABLE_MARKER),
                Some(tag_of(VINES_TAG, true)),
            ),
            (
                Some(VINES),
                Some(DAMAGEABLE_MARKER),
                Some(tag_of(VINES_TAG, true)),
            ),
            (
                Some("0513_LighthouseLure"),
                None,
                Some(tag_of("IO_0513_LighthouseLure", true)),
            ),
            (
                Some("Open"),
                Some(DAMAGEABLE_MARKER),
                Some(tag_of("IO_Open", false)),
            ),
            (
                Some("Marked"),
                Some(OTHER_MARKER),
                Some(tag_of("IO_Marked", true)),
            ),
            (
                None,
                Some(DAMAGEABLE_MARKER),
                Some(tag_of("IO_NoGatherable", true)),
            ),
            (Some("Untagged"), Some(DAMAGEABLE_MARKER), None),
        ]);
        assert_eq!(
            tags,
            HashMap::from([(VINES.to_lowercase(), vec![VINES_TAG.to_owned()])])
        );
    }

    #[test]
    fn a_tag_names_the_gatherables_whose_variants_set_it() {
        const VISTA: u32 = 4_231_706_836;
        const OTHER: u32 = 7;
        let tags = InteractTags::default().with_gatherables([
            (VISTA, tag_of("IO_1124_VistaPoint1", true)),
            (OTHER, tag_of("IO_Other", false)),
        ]);
        assert_eq!(tags.gatherables_with("io_1124_vistapoint1"), [VISTA]);
        assert!(tags.gatherables_with("IO_Missing").is_empty());
    }

    #[test]
    fn an_object_has_its_slice_tags_and_its_variant_tag() {
        let variants = HashMap::from([(
            "io_99b_msq_02_galahadjournal".to_owned(),
            tag_of("IO_99B_MSQ_02_GalahadJournal", false),
        )]);
        let storage = ["SettlementStorage".to_owned()];
        let tags = InteractTags::build(
            &variants,
            [(SETTLEMENT_GUID, None, storage.as_slice())],
            [(JOURNAL_ID, "IO_99B_MSQ_02_GalahadJournal", &[][..])],
        );
        assert_eq!(tags.of(SETTLEMENT_FACET), ["SettlementStorage"]);
        assert_eq!(tags.of(JOURNAL_ID), ["IO_99B_MSQ_02_GalahadJournal"]);
        assert!(tags.of(1).is_empty());
        assert!(tags.knows("settlementstorage"), "an object's tag, any case");
        assert!(!tags.knows("NoSuchTag"));
    }

    #[test]
    fn the_nearest_object_with_a_tag_is_found_by_its_place() {
        /// A second storage, a spawned slice, near the player.
        const NEAR_STORAGE: u64 = 0x0000_0000_0000_7700;
        const SETTLEMENT_PLACE: Place = [9000.0, 4000.0, 100.0];
        const NEAR_PLACE: Place = [100.0, 100.0, 10.0];
        const UNPLACED: u64 = 0x0000_0000_0000_8800;
        /// A placed object with no tag.
        const UNTAGGED: u64 = 0x0000_0000_0000_9900;
        let storage = ["SettlementStorage".to_owned()];
        let tags = InteractTags::build(
            &HashMap::new(),
            [(SETTLEMENT_GUID, None, storage.as_slice())],
            [
                (NEAR_STORAGE, "", storage.as_slice()),
                (UNPLACED, "", storage.as_slice()),
            ],
        )
        .with_places(
            [(SETTLEMENT_GUID, SETTLEMENT_PLACE)],
            [(NEAR_STORAGE, NEAR_PLACE), (UNTAGGED, NEAR_PLACE)],
        );
        assert_eq!(
            tags.nearest_with("settlementstorage", [0.0, 0.0, 0.0]),
            Some((NEAR_STORAGE, NEAR_PLACE)),
            "the nearer one, any case; an object without a place is left out"
        );
        assert_eq!(
            tags.nearest_with("SettlementStorage", [8990.0, 4000.0, 100.0]),
            Some((SETTLEMENT_FACET & !FACET_FREE_BITS, SETTLEMENT_PLACE))
        );
        assert_eq!(tags.nearest_with("NoSuchTag", [0.0, 0.0, 0.0]), None);
    }

    #[test]
    fn a_region_gatherable_s_gather_has_its_variant_tag() {
        const CROWN: &str = "MB_MSQ2_DefeatGawain_Crown";
        const CROWN_TAG: &str = "IO_MB_MSQ2_DefeatGawain_Crown";
        const REGION_POINT_FACET: u64 = 0x5555_0000_0000_0001;
        let tags = InteractTags::build(
            &HashMap::new(),
            [(
                SETTLEMENT_GUID,
                None,
                ["SettlementStorage".to_owned()].as_slice(),
            )],
            [],
        )
        .with_gatherables([(lowercase_crc32(CROWN), tag_of(CROWN_TAG, false))]);
        let crown = Some(lowercase_crc32(CROWN));
        assert!(tags.knows(CROWN_TAG), "a gatherable variant's tag");
        assert_eq!(tags.of_interaction(REGION_POINT_FACET, crown), [CROWN_TAG]);
        assert!(tags.of_interaction(REGION_POINT_FACET, None).is_empty());
        assert_eq!(
            tags.of_interaction(SETTLEMENT_FACET, crown),
            ["SettlementStorage"],
            "an object's own tags come first"
        );
    }

    /// Live 2026-12-30 01:48 to 01:50: the end of each gather of the glyph lock of
    /// `lore_glyphtablet_ancientruins_13_19` (capital `c28bf2b0-cf9b-9168-ed8f-4a482005f421`,
    /// facet 3388036199000991051 in the request) logged the tags of every
    /// `16BS_AncientGlyphLock` variant; its slice has no `VariationData` and the capital no
    /// variant name, so it has no tag and waits for no quest.
    #[test]
    fn a_level_object_without_tags_takes_none_of_its_gatherable_s_variants() {
        const GLYPH_GUID: &str = "c28bf2b0-cf9b-9168-ed8f-4a482005f421";
        const GLYPH_FACET: u64 = 3_388_036_199_000_991_051;
        const GLYPH_LOCK: &str = "16BS_AncientGlyphLock";
        const PORTAL_TAG: &str = "IO_16BS_AncientGlyphLock_Portal_19";
        const REGION_POINT_FACET: u64 = 0x5555_0000_0000_0001;
        let lock = Some(lowercase_crc32(GLYPH_LOCK));
        let tags = InteractTags::build(&HashMap::new(), [(GLYPH_GUID, None, &[][..])], [])
            .with_gatherables([(lowercase_crc32(GLYPH_LOCK), tag_of(PORTAL_TAG, true))]);
        assert!(tags.of_interaction(GLYPH_FACET, lock).is_empty());
        assert!(tags.quest_gate(GLYPH_FACET, lock).is_empty());
        assert_eq!(
            tags.of_interaction(REGION_POINT_FACET, lock),
            [PORTAL_TAG],
            "an object the level does not hold still takes its gatherable's"
        );
        assert_eq!(tags.quest_gate(REGION_POINT_FACET, lock), [PORTAL_TAG]);
    }

    #[test]
    fn an_object_of_a_quest_only_variant_waits_for_its_tag() {
        // Build 25810808: `0513_LighthouseLure` is only on quest, the journal is not; the
        // corrupted nodule A gatherable has variants with and without the flag.
        const LURE_ID: u64 = 0x2222_0000_0000_0010;
        const LURE_TAG: &str = "IO_0513_LighthouseLure";
        const NODULE: &str = "1204_CorruptedNoduleA";
        const NODULE_TAG: &str = "IO_1204_CorruptedNoduleA";
        const LURE: &str = "0513_LighthouseLure";
        const REGION_POINT_FACET: u64 = 0x5555_0000_0000_0001;
        let variants = HashMap::from([
            ("0513_lighthouselure".to_owned(), tag_of(LURE_TAG, true)),
            (
                "io_99b_msq_02_galahadjournal".to_owned(),
                tag_of("IO_99B_MSQ_02_GalahadJournal", false),
            ),
        ]);
        let tags = InteractTags::build(
            &variants,
            [],
            [
                (LURE_ID, "0513_LighthouseLure", &[][..]),
                (JOURNAL_ID, "IO_99B_MSQ_02_GalahadJournal", &[][..]),
            ],
        )
        .with_gatherables([
            (lowercase_crc32(LURE), tag_of(LURE_TAG, true)),
            (lowercase_crc32(NODULE), tag_of(NODULE_TAG, true)),
            (lowercase_crc32(NODULE), tag_of(NODULE_TAG, false)),
        ]);
        assert_eq!(tags.quest_gate(LURE_ID, None), [LURE_TAG]);
        assert_eq!(
            tags.of(LURE_ID),
            [LURE_TAG],
            "the gate tag is an interact tag too"
        );
        assert!(tags.quest_gate(JOURNAL_ID, None).is_empty());
        assert_eq!(
            tags.quest_gate(REGION_POINT_FACET, Some(lowercase_crc32(LURE))),
            [LURE_TAG],
            "a region point of a gatherable whose every variant is only on quest"
        );
        assert!(
            tags.quest_gate(REGION_POINT_FACET, Some(lowercase_crc32(NODULE)))
                .is_empty(),
            "a variant without the flag opens a region point of its gatherable"
        );
        assert!(tags.quest_gate(REGION_POINT_FACET, None).is_empty());
    }
}
