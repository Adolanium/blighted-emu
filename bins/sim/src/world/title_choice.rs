// SPDX-License-Identifier: AGPL-3.0-or-later
//! The title a player shows (2474, progression note section 10): a title the player earned
//! (its level, ranks, achievements or meta achievements earn it, [`SimWorld::earned_titles`]),
//! or none (0). The next own bundle carries it in the social state (type 4176), and the save
//! keeps it. The pronoun type a player chooses (4751) takes the same way: the social state and
//! the save; the social service gets it with the player's view and answers player data calls
//! with it. The chat message type a player types in (2507) shows in the social state too, for its
//! own client and for the players who see it, until [`CHATTING_SHOWN_MS`] after its last call.

use nw_bus::ConnectionRef;
use nw_messages::{
    NOT_CHATTING, PRONOUN_TYPE_COUNT, SetChattingStateRequest, SetPronounRequest, SetTitleRequest,
    ShownSocial,
};

use super::{Player, SimWorld};

/// The title id that shows none.
const NO_TITLE: u32 = 0;
/// How long a chatting state shows after its last 2507 (Inferred, `3v3` 409.704 to 615.814 s:
/// the state showed 0.13 s after each call and ended 5.149 to 5.168 s after the last one, six
/// times; the 0.15 s past 5 s is the same send delay).
pub(super) const CHATTING_SHOWN_MS: u64 = 5_000;

impl Player {
    /// The title and the pronoun type the player shows: its card has them for its own client
    /// and for the players who see it.
    pub(super) fn shown_social(&self) -> ShownSocial {
        ShownSocial {
            title: self.title.unwrap_or(NO_TITLE),
            pronoun: self.pronoun,
            chatting: self.chatting,
            chatted: self.chatted,
        }
    }
}

impl SimWorld {
    /// The client of `connection` asks to show title `request.title`; a title the player did
    /// not earn is refused (logged) and the shown title stays.
    pub fn set_title(&mut self, connection: &ConnectionRef, request: &SetTitleRequest) {
        let Some(earned) = self.earned_titles(connection) else {
            return;
        };
        let title = request.title;
        let allowed = title == NO_TITLE
            || earned.account.contains(&title)
            || earned.character_titles.contains(&title);
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        if !allowed {
            tracing::info!(player = player.number, title, "title not earned: not shown");
            return;
        }
        player.title = (title != NO_TITLE).then_some(title);
        player.title_changed = true;
    }

    /// The client of `connection` chooses pronoun type `request.pronoun`; a type the client's
    /// list does not have is refused (logged).
    pub fn set_pronoun(&mut self, connection: &ConnectionRef, request: &SetPronounRequest) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        if request.pronoun >= PRONOUN_TYPE_COUNT {
            tracing::info!(
                player = player.number,
                pronoun = request.pronoun,
                "no such pronoun type"
            );
            return;
        }
        player.pronoun = request.pronoun;
        player.pronoun_changed = true;
    }

    /// The client of `connection` types in chat message type `request.state` at sim ms
    /// `now_ms`: it shows until [`CHATTING_SHOWN_MS`] after this call.
    pub fn set_chatting_state(
        &mut self,
        connection: &ConnectionRef,
        request: &SetChattingStateRequest,
        now_ms: u64,
    ) {
        let Some(&entity) = self.by_connection.get(connection) else {
            return;
        };
        let Some(mut player) = self.world.get_mut::<Player>(entity) else {
            return;
        };
        if player.chatting != request.state {
            player.chatting = request.state;
            player.chatting_changed = true;
        }
        player.chatted |= request.state != NOT_CHATTING;
        player.chatting_until_ms = now_ms.saturating_add(CHATTING_SHOWN_MS);
    }

    /// Ends the chatting state of each player whose last 2507 is [`CHATTING_SHOWN_MS`] old at
    /// sim ms `now_ms`.
    pub(super) fn tick_chatting(&mut self, now_ms: u64) {
        let mut query = self.world.query::<&mut Player>();
        for mut player in query.iter_mut(&mut self.world) {
            if player.chatting != NOT_CHATTING && now_ms >= player.chatting_until_ms {
                player.chatting = NOT_CHATTING;
                player.chatting_changed = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use nw_content::titles::{TitleRequirement, TitleRules, TitleScope};
    use nw_formats::objectstream::lowercase_crc32;
    use nw_messages::FacetHeader;

    use super::*;
    use crate::player_content::PlayerContent;
    use crate::world::tests::{NOW, SERVER_TIME, admit_at, connection, world_with_spawns};

    const PLAYER: u64 = 7;
    const LEVEL_TITLE: &str = "PlayerTitle_PlayerProgression1";
    const GRANTED_TITLE: &str = "PlayerTitle_Stoic";
    const HEADER: FacetHeader = FacetHeader {
        target: 0,
        entity: 0,
    };

    #[test]
    fn a_pronoun_choice_is_shown_and_saved_and_an_unknown_type_is_refused() {
        const CHOSEN: u8 = 2;
        let mut world = world_with_spawns(Vec::new());
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let ask = |pronoun| SetPronounRequest {
            header: HEADER,
            pronoun,
        };
        world.set_pronoun(&connection(PLAYER), &ask(CHOSEN));
        world.set_pronoun(&connection(PLAYER), &ask(PRONOUN_TYPE_COUNT));
        let entity = world.player_by_number(PLAYER).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        assert_eq!((player.pronoun, player.pronoun_changed), (CHOSEN, true));
        let saved = world
            .positions()
            .into_iter()
            .find_map(|departure| departure.progression)
            .expect("the saved progression");
        assert_eq!(saved.pronoun, CHOSEN);
    }

    fn chatting(world: &mut SimWorld) -> (u32, bool) {
        let entity = world.player_by_number(PLAYER).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        (player.chatting, player.chatting_changed)
    }

    #[test]
    fn a_chatting_state_shows_until_five_seconds_after_the_last_call() {
        /// The chat message type of every retail 2507.
        const TYPING: u32 = 1;
        /// The retail calls came about every 2 s while the player typed.
        const NEXT_CALL_MS: u64 = 2_000;
        let mut world = world_with_spawns(Vec::new());
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        let call = SetChattingStateRequest {
            header: HEADER,
            state: TYPING,
        };
        world.set_chatting_state(&connection(PLAYER), &call, NOW);
        assert_eq!(chatting(&mut world), (TYPING, true));
        let entity = world.player_by_number(PLAYER).expect("player");
        world
            .world
            .get_mut::<Player>(entity)
            .expect("player")
            .chatting_changed = false;
        world.set_chatting_state(&connection(PLAYER), &call, NOW + NEXT_CALL_MS);
        assert_eq!(
            chatting(&mut world),
            (TYPING, false),
            "the same state is no change"
        );
        world.tick_chatting(NOW + CHATTING_SHOWN_MS);
        assert_eq!(
            chatting(&mut world),
            (TYPING, false),
            "the second call keeps it"
        );
        world.tick_chatting(NOW + NEXT_CALL_MS + CHATTING_SHOWN_MS);
        assert_eq!(chatting(&mut world), (NOT_CHATTING, true));
        let player = world.world.get::<Player>(entity).expect("player");
        assert_eq!(player.shown_social().chatting, NOT_CHATTING);
    }

    fn shown(world: &mut SimWorld) -> (Option<u32>, bool) {
        let entity = world.player_by_number(PLAYER).expect("player");
        let player = world.world.get::<Player>(entity).expect("player");
        (player.title, player.title_changed)
    }

    #[test]
    fn only_an_earned_title_is_shown_and_saved() {
        let mut world = world_with_spawns(Vec::new());
        world.content = Arc::new(PlayerContent {
            titles: TitleRules::build([
                (
                    LEVEL_TITLE,
                    TitleScope::Account,
                    TitleRequirement::PlayerLevel(0),
                ),
                (
                    GRANTED_TITLE,
                    TitleScope::Account,
                    TitleRequirement::Granted,
                ),
            ]),
            ..PlayerContent::default()
        });
        world
            .admit(&admit_at(PLAYER, 0.0, true), NOW, SERVER_TIME)
            .expect("admit");
        assert_eq!(shown(&mut world), (None, false));
        let ask = |title| SetTitleRequest {
            header: HEADER,
            title,
        };
        world.set_title(&connection(PLAYER), &ask(lowercase_crc32(GRANTED_TITLE)));
        assert_eq!(
            shown(&mut world),
            (None, false),
            "a grant this server never stored"
        );
        world.set_title(&connection(PLAYER), &ask(lowercase_crc32(LEVEL_TITLE)));
        assert_eq!(
            shown(&mut world),
            (Some(lowercase_crc32(LEVEL_TITLE)), true)
        );
        let saved = world
            .positions()
            .into_iter()
            .find_map(|departure| departure.progression)
            .expect("a save");
        assert_eq!(saved.title, Some(lowercase_crc32(LEVEL_TITLE)));
        world.set_title(&connection(PLAYER), &ask(NO_TITLE));
        assert_eq!(shown(&mut world).0, None);
    }
}
