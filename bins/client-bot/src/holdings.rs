// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the own character holds besides its bag and its gear, as the server's own states and the
//! trading post's answers tell it: the storages it asked for, its houses, its company, its camp,
//! its orders, its titles, its season and its war sign-ups.

use std::collections::BTreeMap;

use nw_messages::contracts::{Contract, ContractMessage, status};
use nw_messages::facet::component;
use nw_messages::item_calls::ContainerRef;
use nw_messages::player_data::NO_GUILD;
use nw_messages::seasons::{
    SEASONS_REWARDS_TYPE_INDEX, SeasonsMessage, SeasonsRewardsState, response,
};
use nw_messages::travel::TravelServerMsg;
use nw_messages::travel_states::{NO_PHASED_ENTITY, OwnedHouse};
use nw_messages::war_roster::SignupData;
use nw_messages::{ItemRecord, MemberState, RAW_ID_LEN, Reader, facet_of_raw_id};

/// The status of an interaction the server took (Observed: 1 in the answers to 351 retail uses of
/// the kinds the bot plays; `99a_msq_15` 1790416404307 ms).
const INTERACTION_TAKEN: u8 = 1;
/// The result of a furniture call that was carried out.
const FURNITURE_DONE: u8 = 0;
/// The columns of a season card.
const CARD_COLUMNS: u8 = 4;
/// The squares of a season card.
const CARD_SQUARES: u8 = 16;
/// How far apart the number of a card and that of the next card are (Observed in 5645 bodies next
/// to the own state: 61 for card 14 of template 5, 62 for 15 and 2, 65 for 16 and 1, 77 for 17
/// and 9, 29 for 6 and 5; `20261002-184508-050`, `20261010-110909-222`, `Hive_Seasons_Rewards`).
const CARD_NUMBER_STEP: u32 = 4;
/// The counts of a season in `SeasonBitmaskCount`; the first one is that of the redeemed words.
const COUNTS_PER_SEASON: usize = 3;

/// Something the server sent whose content tells the bot nothing new: only that it came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sign {
    /// An answer of this message type.
    Message(u64),
    /// An own state of this class.
    State(u64),
    /// The gear sets of the own paperdoll.
    Loadouts,
    /// The visible worn items of the own paperdoll.
    WornItems,
    /// The own home points.
    HomePoints,
    /// The start of a travel to a house.
    HomeTravel,
    /// The flag of the matchmaking that the group's activity is made ready.
    GroupActivity,
    /// An interaction of the character that the server took.
    Interaction,
    /// A state of an encounter in view.
    Encounter,
}

/// The own season card and season pass, as the own season state tells them.
#[derive(Debug, Default)]
pub struct Season {
    template: u8,
    cards_done: u16,
    rerolls: u8,
    wild_stamps: u16,
    stamped: Vec<u16>,
    seasons: Vec<u32>,
    bitmask_counts: Vec<u8>,
    redeemed: Vec<u64>,
    /// The result of the last answer to a season call.
    answer: Option<u32>,
}

impl Season {
    fn read(&mut self, state: &SeasonsRewardsState) {
        self.template = state.card_template.unwrap_or(self.template);
        self.cards_done = state.card_count.unwrap_or(self.cards_done);
        self.rerolls = state.reroll_count.unwrap_or(self.rerolls);
        self.wild_stamps = state.wild_stamp_count.unwrap_or(self.wild_stamps);
        if let Some(stamped) = &state.stamped_squares {
            stamped.apply_to(&mut self.stamped);
        }
        if let Some(seasons) = &state.season_ids {
            seasons.apply_to(&mut self.seasons);
        }
        if let Some(counts) = &state.season_bitmask_count {
            counts.apply_to(&mut self.bitmask_counts);
        }
        if let Some(redeemed) = &state.redeem_bitmask {
            redeemed.apply_to(&mut self.redeemed);
        }
    }

    /// The number of the card in a stamp call.
    pub fn card_number(&self) -> u32 {
        u32::from(self.cards_done) * CARD_NUMBER_STEP + u32::from(self.template)
    }

    /// How many cards the character filled.
    pub const fn cards_done(&self) -> u16 {
        self.cards_done
    }

    /// How often it changed the tasks of this card.
    pub const fn rerolls(&self) -> u8 {
        self.rerolls
    }

    /// The wild stamps it has.
    pub const fn wild_stamps(&self) -> u16 {
        self.wild_stamps
    }

    /// Whether the square `[row, column]` of the card has a stamp.
    pub fn is_stamped(&self, [row, column]: [u8; 2]) -> bool {
        let word = self.stamped.first().copied().unwrap_or_default();
        word >> (row * CARD_COLUMNS + column) & 1 == 1
    }

    /// The first square of the card with no stamp: its row and column.
    pub fn free_square(&self) -> Option<[u8; 2]> {
        (0..CARD_SQUARES)
            .map(|square| [square / CARD_COLUMNS, square % CARD_COLUMNS])
            .find(|square| !self.is_stamped(*square))
    }

    /// Whether the character took the reward with the index `reward` of the season `season`
    /// (CRC-32 of its lowercase id); `None` for a season it does not have.
    pub fn took_reward(&self, season: u32, reward: usize) -> Option<bool> {
        let place = self.seasons.iter().position(|known| *known == season)?;
        let words = |place: usize| {
            let count = self.bitmask_counts.get(place * COUNTS_PER_SEASON);
            count.copied().map(usize::from)
        };
        let first: usize = (0..place).filter_map(words).sum();
        let word_bits = u64::BITS as usize;
        let word = reward / word_bits;
        if word >= words(place)? {
            return Some(false);
        }
        let taken = self.redeemed.get(first + word)?;
        Some(taken >> (reward % word_bits) & 1 == 1)
    }

    /// Why the server refused the last season call; `None` when it did not.
    pub fn refusal(&self) -> Option<u32> {
        self.answer.filter(|result| *result != response::SUCCESS)
    }
}

/// The holdings of one character.
#[derive(Debug, Default)]
pub struct Holdings {
    /// The own entity's id, from the last entry.
    own_id: Option<[u8; RAW_ID_LEN]>,
    /// The items of each storage the client asked for, by the storage's id.
    storages: BTreeMap<[u8; RAW_ID_LEN], Vec<ItemRecord>>,
    houses: Vec<OwnedHouse>,
    /// The facet entity of the house plot the character is in.
    inside: Option<u64>,
    /// The index of the furniture that the character placed or moved last.
    furniture: Option<u16>,
    /// The titles the character may show, and the one it shows (0: none).
    titles: Vec<u32>,
    title: Option<u32>,
    /// Whether the character spent attribute points.
    spent_attributes: bool,
    season: Season,
    /// The camp of the character that stands.
    camp: Option<[u8; RAW_ID_LEN]>,
    camp_skin: Option<u32>,
    company: Option<[u8; RAW_ID_LEN]>,
    treasury: u64,
    /// The ids of the contracts of the last search.
    found: Vec<[u8; RAW_ID_LEN]>,
    /// The own contracts that are open.
    orders: Vec<Contract>,
    /// Whether the character waits for its travel to a house.
    travels_home: bool,
    /// The game modes the character is in a queue for (CRC-32 of each lowercase id).
    queues: Vec<u32>,
    /// The wars the character is signed up for, by territory.
    signups: BTreeMap<u16, SignupData>,
    /// The last territory whose access the server named, and that access.
    access: Option<(u16, u32)>,
    /// How often each sign came.
    signs: BTreeMap<Sign, u32>,
}

impl Holdings {
    /// The character entered a level as the entity `own_id`.
    pub const fn enter(&mut self, own_id: [u8; RAW_ID_LEN]) {
        self.own_id = Some(own_id);
    }

    /// Counts one more `sign`.
    fn came(&mut self, sign: Sign) {
        *self.signs.entry(sign).or_default() += 1;
    }

    /// How often `sign` came.
    pub fn signs(&self, sign: Sign) -> u32 {
        self.signs.get(&sign).copied().unwrap_or_default()
    }

    /// Reads one own state.
    pub fn read(&mut self, state: &MemberState) {
        self.came(Sign::State(state.type_index()));
        match state {
            MemberState::Paperdoll(paperdoll) => {
                if let Some(owner) = &paperdoll.owner {
                    if owner.loadouts.is_some() {
                        self.came(Sign::Loadouts);
                    }
                    if owner.visible_items.is_some() {
                        self.came(Sign::WornItems);
                    }
                }
            }
            MemberState::PlayerHome(home) if home.home_points.is_some() => {
                self.came(Sign::HomePoints);
            }
            MemberState::GameModeParticipant(participant) => {
                if let Some(queuing) = &participant.queuing {
                    self.queues = queuing.elements.iter().map(|entry| entry.mode).collect();
                }
                if participant.service.replicating_group.is_some() {
                    self.came(Sign::GroupActivity);
                }
            }
            MemberState::GlobalStorage(storage) => {
                if let Some(storages) = &storage.storages {
                    storages.apply_to(&mut self.storages);
                }
            }
            MemberState::PlayerHousing(housing) => {
                if let Some(houses) = &housing.owned_houses {
                    self.houses.clone_from(&houses.elements);
                }
                if let Some(plot) = housing.phased_plot {
                    self.inside = (plot != NO_PHASED_ENTITY).then_some(plot);
                }
                if let Some(travels) = housing.is_fast_travel_channeling {
                    self.travels_home = travels;
                    if travels {
                        self.came(Sign::HomeTravel);
                    }
                }
            }
            MemberState::TerritoryInteractor(interactor) => {
                if let Some(signups) = &interactor.signups {
                    signups.apply_to(&mut self.signups);
                }
            }
            MemberState::Social(social) => self.title = social.title.or(self.title),
            MemberState::Attributes(attributes) => {
                if let Some(points) = &attributes.persistent {
                    self.spent_attributes = points.spent.iter().any(|(_, points)| *points > 0);
                }
            }
            MemberState::Recorded {
                class: SEASONS_REWARDS_TYPE_INDEX,
                body,
            } => {
                if let Ok(season) = SeasonsRewardsState::read(&mut Reader::new(body)) {
                    self.season.read(&season);
                }
            }
            MemberState::Camping(camping) => {
                if let Some(camp) = &camping.current_camp {
                    self.camp = Some(camp.id).filter(|id| *id != [0; RAW_ID_LEN]);
                }
                self.camp_skin = camping.camp_skin.or(self.camp_skin);
            }
            MemberState::Guilds(company) => {
                if let Some(id) = company.guild_id {
                    self.company = (id != NO_GUILD).then_some(id);
                }
                self.treasury = company.treasury.unwrap_or(self.treasury);
            }
            _ => {}
        }
    }

    /// Counts one message of the type `type_index`.
    pub fn read_message(&mut self, type_index: u64) {
        self.came(Sign::Message(type_index));
    }

    /// Counts the answer `status` to an interaction when the server took it.
    pub fn read_interaction(&mut self, status: u8) {
        if status == INTERACTION_TAKEN {
            self.came(Sign::Interaction);
        }
    }

    /// Counts one state of an encounter in view.
    pub fn read_encounter(&mut self) {
        self.came(Sign::Encounter);
    }

    /// Takes the access of the character to the territory `territory`.
    pub const fn read_access(&mut self, territory: u16, access: u32) {
        self.access = Some((territory, access));
    }

    /// Reads one answer or notice of the trading post.
    pub fn read_contracts(&mut self, message: &ContractMessage) {
        match message {
            ContractMessage::SearchResults(answer) => {
                self.found = answer.contracts.iter().map(|found| found.id).collect();
            }
            ContractMessage::LookedUp(answer) => {
                self.orders.clone_from(&answer.0.contracts);
            }
            ContractMessage::Notice(notice) => {
                self.orders.retain(|order| order.id != notice.contract.id);
                if notice.contract.local_creator {
                    self.orders.push(notice.contract.clone());
                }
            }
            ContractMessage::Found(_)
            | ContractMessage::FullyCompleted(_)
            | ContractMessage::Failed(_) => {}
        }
        self.orders
            .retain(|order| order.status == status::AVAILABLE);
    }

    /// Reads one answer to a housing or travel call.
    pub fn read_travel(&mut self, answer: &TravelServerMsg) {
        match answer {
            TravelServerMsg::PlaceItemResult { result, index, .. }
            | TravelServerMsg::MoveItemResult { result, index, .. }
                if *result == FURNITURE_DONE =>
            {
                self.furniture = Some(*index);
            }
            TravelServerMsg::RemoveItemResult { result, .. } if *result == FURNITURE_DONE => {
                self.furniture = None;
            }
            _ => {}
        }
    }

    /// Reads one answer to a season call.
    pub const fn read_season_answer(&mut self, answer: SeasonsMessage) {
        self.season.answer = Some(match answer {
            SeasonsMessage::Response { result, .. } | SeasonsMessage::Redeemed { result, .. } => {
                result
            }
        });
    }

    /// Takes the titles the server says the character may show.
    pub fn read_titles(&mut self, titles: Vec<u32>) {
        self.titles = titles;
    }

    /// The own entity's id.
    pub const fn own_id(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.own_id
    }

    /// The own storage, as the storage calls name it.
    pub fn storage_ref(&self) -> Option<ContainerRef> {
        let id = self.own_id?;
        let entity = facet_of_raw_id(&id);
        Some(ContainerRef {
            id,
            entity,
            extra: (entity ^ component::GLOBAL_STORAGE_CHILD)
                .wrapping_add(component::GLOBAL_STORAGE_CONTAINER),
        })
    }

    /// The stack `instance` in a storage.
    pub fn stored(&self, instance: &[u8; RAW_ID_LEN]) -> Option<&ItemRecord> {
        self.storages
            .values()
            .flatten()
            .find(|item| item.quantity > 0 && item.instance == *instance)
    }

    /// The own houses.
    pub fn houses(&self) -> &[OwnedHouse] {
        &self.houses
    }

    /// The facet entity of the house plot the character is in.
    pub const fn inside(&self) -> Option<u64> {
        self.inside
    }

    /// The index of the furniture the character placed or moved last, until it picks it up.
    pub const fn furniture(&self) -> Option<u16> {
        self.furniture
    }

    /// The titles the character may show, once the server told them.
    pub fn titles(&self) -> &[u32] {
        &self.titles
    }

    /// The title the character shows (0: none), once its state came.
    pub const fn title(&self) -> Option<u32> {
        self.title
    }

    /// Whether the character spent attribute points.
    pub const fn spent_attributes(&self) -> bool {
        self.spent_attributes
    }

    /// The season card and the season pass.
    pub const fn season(&self) -> &Season {
        &self.season
    }

    /// Whether a camp of the character stands.
    pub const fn camped(&self) -> bool {
        self.camp.is_some()
    }

    /// The id of the character's camp that stands.
    pub const fn camp(&self) -> Option<[u8; RAW_ID_LEN]> {
        self.camp
    }

    /// Whether the character waits for its travel to a house.
    pub const fn travels_home(&self) -> bool {
        self.travels_home
    }

    /// The game modes the character is in a queue for (CRC-32 of each lowercase id).
    pub fn queues(&self) -> &[u32] {
        &self.queues
    }

    /// The wars the character is signed up for, by territory.
    pub const fn signups(&self) -> &BTreeMap<u16, SignupData> {
        &self.signups
    }

    /// The access of the character to `territory`, when the server named that territory last.
    pub fn access(&self, territory: u16) -> Option<u32> {
        self.access
            .filter(|(named, _)| *named == territory)
            .map(|(_, access)| access)
    }

    /// The camp skin in use.
    pub const fn camp_skin(&self) -> Option<u32> {
        self.camp_skin
    }

    /// Whether the character is in a company.
    pub const fn in_company(&self) -> bool {
        self.company.is_some()
    }

    /// The coins of the company's treasury, hundredths.
    pub const fn treasury(&self) -> u64 {
        self.treasury
    }

    /// The contracts of the last trading post search.
    pub fn found(&self) -> &[[u8; RAW_ID_LEN]] {
        &self.found
    }

    /// The own contracts that are open.
    pub fn orders(&self) -> &[Contract] {
        &self.orders
    }
}

#[cfg(test)]
mod tests {
    use nw_messages::game_mode_participant::{GameModeParticipantState, QueueEntry};
    use nw_messages::items::FullList;
    use nw_messages::keyed_list::{KeyedList, MapChange};
    use nw_messages::loot::GlobalStorageState;
    use nw_messages::social::states::GuildsState;
    use nw_messages::travel_states::{PLAYER_HOUSING_TYPE_INDEX, PlayerHousingState};
    use nw_messages::war_roster::TerritoryInteractorState;
    use nw_messages::war_signup::SIDE_DEFENDER;

    use super::*;

    const STORAGE: [u8; RAW_ID_LEN] = [1; RAW_ID_LEN];
    const STACK: [u8; RAW_ID_LEN] = [2; RAW_ID_LEN];

    #[test]
    fn a_storage_stays_until_a_change_removes_it() {
        let mut held = Holdings::default();
        let storage = |storages| {
            MemberState::GlobalStorage(GlobalStorageState {
                storages: Some(storages),
                ..GlobalStorageState::default()
            })
        };
        let stack = ItemRecord {
            quantity: 3,
            instance: STACK,
            ..ItemRecord::EMPTY_SLOT
        };
        held.read(&storage(KeyedList::full(1, vec![(STORAGE, vec![stack])])));
        assert_eq!(held.stored(&STACK).map(|item| item.quantity), Some(3));
        held.read(&storage(KeyedList::Changes(vec![MapChange {
            key: STORAGE,
            version: Some(2),
            value: None,
        }])));
        assert_eq!(held.stored(&STACK), None);
    }

    /// The own season states of `Hive_Seasons_Rewards` at 23.896, 38.298, 42.198 and 42.598 s:
    /// a stamp on the row 2 and the column 0 of the old card, the new card, and its first two
    /// wild stamps.
    #[test]
    fn the_season_card_follows_the_retail_states() {
        let old = [1, 12, 0, 1, 149, 7, 1, 159, 105, 0, 1, 149, 7, 1, 143, 73];
        let first_wild = [
            1, 140, 0, 1, 131, 13, 1, 0, 8, 0, 1, 131, 13, 1, 0, 8, 2, 0, 2,
        ];
        let second_wild = [
            1, 140, 0, 1, 139, 13, 1, 0, 72, 0, 1, 139, 13, 1, 0, 72, 2, 0, 1,
        ];
        let mut held = Holdings::default();
        let mut read = |body: &[u8]| {
            held.read(&MemberState::Recorded {
                class: SEASONS_REWARDS_TYPE_INDEX,
                body: body.to_vec(),
            });
            let season = held.season();
            (season.free_square(), season.wild_stamps())
        };
        assert_eq!(read(&old), (Some([0, 1]), 0));
        assert_eq!(read(&first_wild), (Some([0, 0]), 2));
        assert_eq!(read(&second_wild), (Some([0, 0]), 1));
        assert!(held.season().is_stamped([0, 3]));
        assert!(held.season().is_stamped([1, 2]));
    }

    /// Retail: 29 in the stamps on the card of the template 5 with 6 cards done.
    #[test]
    fn a_card_and_a_reward_are_named_as_retail_names_them() {
        const SEASONS: [u32; 2] = [7, 8];
        let season = Season {
            template: 5,
            cards_done: 6,
            seasons: SEASONS.to_vec(),
            bitmask_counts: vec![2, 0, 2, 1, 0, 1],
            redeemed: vec![0, 0, 0b10],
            ..Season::default()
        };
        assert_eq!(season.card_number(), 29);
        assert_eq!(season.took_reward(SEASONS[0], 1), Some(false));
        assert_eq!(season.took_reward(SEASONS[1], 1), Some(true));
        assert_eq!(season.took_reward(SEASONS[1], 64), Some(false));
        assert_eq!(season.took_reward(9, 1), None);
    }

    /// The 2801 container of the retail capture `Hive Container`.
    #[test]
    fn the_own_storage_has_the_retail_name() {
        let mut held = Holdings::default();
        held.enter(*b"\xcc\x74\xa9\x44\xf3\x14\x4e\xe3\x5e\xc8\xa8\x33\x66\x18\x39\x64");
        let storage = held.storage_ref().expect("entered");
        assert_eq!(storage.entity, 0xe34e_14f3_44a9_74cc);
        assert_eq!(storage.extra, 0x8108_99a7_b3c2_eb90);
    }

    #[test]
    fn a_queue_and_a_travel_home_begin_and_end_with_their_states() {
        const MODE: u32 = 7;
        let mut held = Holdings::default();
        let queues = |modes: &[u32]| {
            MemberState::GameModeParticipant(GameModeParticipantState {
                queuing: Some(FullList::first(
                    modes
                        .iter()
                        .map(|mode| QueueEntry {
                            mode: *mode,
                            joined_ns: 0,
                            unknown: 0,
                            match_size: 0,
                            flag: 1,
                        })
                        .collect(),
                )),
                ..GameModeParticipantState::default()
            })
        };
        held.read(&queues(&[MODE]));
        assert_eq!(held.queues(), [MODE]);
        held.read(&queues(&[]));
        assert!(held.queues().is_empty());
        for travels in [true, false] {
            held.read(&MemberState::PlayerHousing(PlayerHousingState {
                is_fast_travel_channeling: Some(travels),
                ..PlayerHousingState::default()
            }));
            assert_eq!(held.travels_home(), travels);
        }
        assert_eq!(held.signs(Sign::HomeTravel), 1);
        assert_eq!(held.signs(Sign::State(PLAYER_HOUSING_TYPE_INDEX)), 2);
        assert_eq!(held.signs(Sign::GroupActivity), 0);
    }

    #[test]
    fn only_a_taken_interaction_counts() {
        const REFUSED: u8 = 2;
        let mut held = Holdings::default();
        held.read_interaction(REFUSED);
        assert_eq!(held.signs(Sign::Interaction), 0);
        held.read_interaction(INTERACTION_TAKEN);
        assert_eq!(held.signs(Sign::Interaction), 1);
    }

    #[test]
    fn a_war_sign_up_stays_until_a_change_removes_it() {
        const TERRITORY: u16 = 15;
        let signup = SignupData {
            company: STORAGE,
            side: SIDE_DEFENDER,
            on_roster: 0,
            flag: 0,
        };
        let state = |value| {
            MemberState::TerritoryInteractor(Box::new(TerritoryInteractorState {
                signups: Some(KeyedList::Changes(vec![MapChange {
                    key: TERRITORY,
                    version: Some(1),
                    value,
                }])),
                ..TerritoryInteractorState::default()
            }))
        };
        let mut held = Holdings::default();
        held.read(&state(Some(signup)));
        assert_eq!(held.signups(), &BTreeMap::from([(TERRITORY, signup)]));
        held.read(&state(None));
        assert!(held.signups().is_empty());
    }

    #[test]
    fn the_access_is_that_of_the_territory_named_last() {
        const ACCESS: u32 = 2;
        let mut held = Holdings::default();
        held.read_access(1, ACCESS);
        assert_eq!((held.access(1), held.access(2)), (Some(ACCESS), None));
        held.read_access(2, 0);
        assert_eq!((held.access(1), held.access(2)), (None, Some(0)));
    }

    #[test]
    fn a_zero_company_id_is_no_company() {
        let mut held = Holdings::default();
        let company = |id| {
            MemberState::Guilds(Box::new(GuildsState {
                guild_id: Some(id),
                ..GuildsState::default()
            }))
        };
        held.read(&company(STORAGE));
        assert!(held.in_company());
        held.read(&company(NO_GUILD));
        assert!(!held.in_company());
    }
}
