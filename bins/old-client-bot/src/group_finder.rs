// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Group Finder check of `old-client-bot systems --check group-finder`: two bots use the
//! Group Finder end to end through the client's calls (`nw_messages::social::group_finder`).
//!
//! The leader makes a listing (3509, answered with 3374). The applicant lists the listings
//! (1960, answered with 3461), finds the leader's, inspects it (1147, answered with 2010) and
//! applies (3510, answered with 861). The leader reads the application from its listing state
//! (1091 slot 3) and rejects it (1383, answered with 3473; the applicant gets 2985). The
//! applicant applies again and withdraws (3513 with the id the leader read, answered with
//! 3465), applies again and withdraws all (1553, answered with 3468). It applies a last time;
//! the leader accepts (3515, answered with 3470; the applicant gets 3485), the applicant
//! confirms the invite (105, answered with 1708) and the leader's listing state shows both
//! members. The leader turns the listing into a group (4723), the applicant confirms (4739)
//! and both groups states name the group. The leader then makes a second listing, the
//! applicant lists it, the leader removes it (1683, answered with 3459) and the applicant's
//! next list no longer holds it. Both leave the group at the end.
//!
//! The applicant learns the id of its application only from the accept (3485): the withdraw of
//! one application (3513) takes the id that the leader read from its listing state, through
//! the check's board (a test plan: what id a client sends there is Unknown).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nw_content::instances::{InstanceCatalog, InstanceKind};
use nw_messages::game_mode::character_text;
use nw_messages::social::SocialFacet;
use nw_messages::social::SocialPush;
use nw_messages::social::group_finder::{
    ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX, CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX,
    CREATE_GROUP_SUCCESS_TYPE_INDEX, GroupFinderCall, GroupFinderGroupDataState,
    GroupFinderGroupListEntry, GroupFinderGroupMetadata, GroupFinderPush,
    REJECT_APPLICATION_SUCCESS_TYPE_INDEX, REMOVE_ALL_APPLICATIONS_SUCCESS_TYPE_INDEX,
    REMOVE_APPLICATION_SUCCESS_TYPE_INDEX, REMOVE_GROUP_SUCCESS_TYPE_INDEX,
    SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX,
};
use nw_messages::wire::RAW_ID_LEN;

use crate::activity::{Act, BotSight, Proof, STEP_WAIT, Step, step};
use crate::group::{GroupSeat, leave_group_step};
use crate::rep::Received;
use crate::systems::{OTHER_BOT_WAIT, SystemsBoard, SystemsData, seat_character, tell, wait_for};

/// The bots of the check: the leader and the applicant.
pub const GROUP_FINDER_BOTS: usize = 2;
/// The seats of the leader and of the applicant.
const LEADER_SEAT: usize = 0;
const APPLICANT_SEAT: usize = 1;
/// The roles of the leader and of the applicant (`GroupFinderRole`; Observed: 2, 3 and 4 in
/// the retail member blobs).
const LEADER_ROLE: u8 = 2;
const APPLICANT_ROLE: u8 = 3;
/// The flags of a listing's metadata (Observed: `[1, 0, 0]` and `[0, 0x1c, 0]` in
/// `Playthrough_Part_01`).
const LISTING_FLAGS: [u8; 3] = [1, 0, 0];
const LISTING_TAIL_FLAGS: [u8; 3] = [0, 0x1c, 0];
/// The title of the bots' listings.
const LISTING_TITLE: &[u8] = b"systems check";
/// The filter flag and the page of a list call (Observed: 1 and 0 in retail).
const LIST_FILTER: u8 = 1;
const FIRST_PAGE: u16 = 0;
/// The members of the listing once the applicant joined it.
const JOINED_MEMBERS: usize = 2;
/// The board keys.
const KEY_LISTED: &str = "finder listed";
const KEY_APPLIED_TO_REJECT: &str = "finder applied to reject";
const KEY_APPLIED_TO_WITHDRAW: &str = "finder applied to withdraw";
const KEY_APPLIED_TO_WITHDRAW_ALL: &str = "finder applied to withdraw all";
const KEY_APPLICATION: &str = "finder application";
const KEY_WITHDRAWN: &str = "finder withdrawn";
const KEY_APPLIED_TO_JOIN: &str = "finder applied to join";
const KEY_CONFIRMED: &str = "finder invite confirmed";
const KEY_CONVERT_ASKED: &str = "finder convert asked";
const KEY_RELISTED: &str = "finder listed again";
const KEY_SEEN_AGAIN: &str = "finder second listing seen";
const KEY_REMOVED: &str = "finder listing removed";

/// The id of the application of character `character` (UUID text) in listing state `state`
/// (slot 3: the ids and the applicants' cards in one order) that is not one of `handled`.
pub fn application_of(
    state: &GroupFinderGroupDataState,
    character: &str,
    handled: &[String],
) -> Option<String> {
    let ids = state.application_ids.as_ref()?;
    let cards = state.application_member_blobs.as_ref()?;
    ids.elements
        .iter()
        .zip(&cards.elements)
        .find(|(id, card)| {
            card.character_id.eq_ignore_ascii_case(character) && !handled.contains(id)
        })
        .map(|(id, _)| id.clone())
}

/// The id of the listing in `groups` whose leader is character `leader` (UUID text).
pub fn listing_of(groups: &[GroupFinderGroupListEntry], leader: &str) -> Option<[u8; RAW_ID_LEN]> {
    groups
        .iter()
        .find(|entry| {
            entry
                .leader_id
                .0
                .is_some_and(|id| character_text(id).eq_ignore_ascii_case(leader))
        })
        .map(|entry| entry.group_id)
}

/// The Group Finder pushes among `messages`.
fn finder_pushes(messages: &[Received]) -> impl Iterator<Item = GroupFinderPush> + '_ {
    messages.iter().filter_map(|received| {
        let index = received.envelope.type_index()?;
        match SocialPush::decode(index, &received.envelope.body)?.ok()? {
            (_, SocialPush::GroupFinder(push)) => Some(push),
            _ => None,
        }
    })
}

/// The listings of the first list answer (3461) among `messages`.
fn listed(messages: &[Received]) -> Option<Vec<GroupFinderGroupListEntry>> {
    finder_pushes(messages).find_map(|push| match push {
        GroupFinderPush::GetGroupListSuccess { groups, .. } => Some(groups),
        _ => None,
    })
}

/// An act that sends the Group Finder call `make` writes; it waits while `make` gives `None`.
fn finder_call(make: impl Fn() -> Option<GroupFinderCall> + 'static) -> Act {
    Act::Dynamic(Box::new(move |sight| {
        let call = make()?;
        Some(
            call.encode(SocialFacet::Groups.header(sight.own))
                .map(|body| vec![(call.type_index(), body)]),
        )
    }))
}

/// A proof that the own groups state names a group.
fn in_group() -> Proof {
    Proof::Check(
        Box::new(|sight| sight.in_group.then_some(Ok(()))),
        "a group in the own groups state".to_owned(),
    )
}

/// The metadata of the bots' listings: an expedition of game mode `game_mode_crc`.
fn listing_metadata(game_mode_crc: u32) -> GroupFinderGroupMetadata {
    GroupFinderGroupMetadata {
        flags: LISTING_FLAGS,
        game_mode_crc,
        tail_flags: LISTING_TAIL_FLAGS,
        title: LISTING_TITLE.to_vec(),
        ..GroupFinderGroupMetadata::default()
    }
}

/// The step that makes a listing for `game_mode_crc` (3509, answered with 3374).
fn create_listing(what: &str, game_mode_crc: u32) -> Step {
    step(
        format!("{what} (3509)"),
        vec![finder_call(move || {
            Some(GroupFinderCall::CreateGroup {
                metadata: listing_metadata(game_mode_crc),
                role: LEADER_ROLE,
                role_sets: Vec::new(),
            })
        })],
        Proof::Message(CREATE_GROUP_SUCCESS_TYPE_INDEX),
        STEP_WAIT,
    )
}

/// The first step of a bot: it leaves a group, a listing and the applications an earlier run
/// left (the social service keeps them while it runs).
fn clean_start() -> Step {
    let mut start =
        leave_group_step("leave a group, a listing and the applications of an earlier run");
    start
        .acts
        .push(finder_call(|| Some(GroupFinderCall::RemoveGroup)));
    start
        .acts
        .push(finder_call(|| Some(GroupFinderCall::RemoveAllApplications)));
    start
}

/// The steps of the bot of `seat` in the Group Finder check (module text), or what the content
/// lacks.
///
/// # Errors
///
/// Names the content that has no expedition.
pub fn group_finder_steps(seat: &GroupSeat, data: &SystemsData<'_>) -> Result<Vec<Step>, String> {
    let game_mode_crc = InstanceCatalog::from_tables(data.activity.tables)
        .modes()
        .filter(|mode| mode.kind == InstanceKind::Expedition)
        .min_by(|a, b| a.id.cmp(&b.id))
        .map(|mode| mode.crc)
        .ok_or("the content has no expedition game mode")?;
    let mut steps = vec![clean_start()];
    if seat.number() == LEADER_SEAT {
        steps.extend(leader_steps(seat, &data.board, game_mode_crc));
    } else {
        steps.extend(applicant_steps(seat, &data.board, game_mode_crc));
    }
    steps.push(leave_group_step("leave the group (2252)"));
    Ok(steps)
}

/// The step in which the leader reads the newest application of the applicant from its listing
/// state, keeps its id in `read` and notes it in `handled`.
fn read_application(
    seat: &GroupSeat,
    read: &Rc<RefCell<Option<String>>>,
    handled: &Rc<RefCell<Vec<String>>>,
    what: &str,
) -> Step {
    let seat = seat.clone();
    let read = Rc::clone(read);
    let handled = Rc::clone(handled);
    step(
        format!("the listing state (1091) shows the application {what}"),
        Vec::new(),
        Proof::Check(
            Box::new(move |sight| {
                let applicant = seat_character(&seat, APPLICANT_SEAT)?;
                let id =
                    application_of(sight.world.group_finder()?, &applicant, &handled.borrow())?;
                handled.borrow_mut().push(id.clone());
                *read.borrow_mut() = Some(id);
                Some(Ok(()))
            }),
            "the applicant's application in slot 3 of the listing state".to_owned(),
        ),
        OTHER_BOT_WAIT,
    )
}

/// A call of the leader on the application `read` of the listing of its listing state.
fn on_application(
    read: &Rc<RefCell<Option<String>>>,
    make: fn([u8; RAW_ID_LEN], String) -> GroupFinderCall,
) -> Act {
    let read = Rc::clone(read);
    Act::Dynamic(Box::new(move |sight| {
        let listing = sight.world.group_finder()?.group_id?;
        let call = make(listing, read.borrow().clone()?);
        Some(
            call.encode(SocialFacet::Groups.header(sight.own))
                .map(|body| vec![(call.type_index(), body)]),
        )
    }))
}

fn leader_steps(seat: &GroupSeat, board: &Arc<SystemsBoard>, game_mode_crc: u32) -> Vec<Step> {
    let read: Rc<RefCell<Option<String>>> = Rc::default();
    let handled: Rc<RefCell<Vec<String>>> = Rc::default();
    let posted = Arc::clone(board);
    let noted = Rc::clone(&read);
    vec![
        create_listing("make a listing", game_mode_crc),
        step(
            "the own listing state (1091) names the listing",
            vec![tell(board, KEY_LISTED, |_| String::new())],
            Proof::Check(
                Box::new(|sight| {
                    let state = sight.world.group_finder()?;
                    state.group_id.map(|_| Ok(()))
                }),
                "a listing id in the listing state".to_owned(),
            ),
            STEP_WAIT,
        ),
        wait_for(board, KEY_APPLIED_TO_REJECT, "first application"),
        read_application(seat, &read, &handled, "to reject"),
        step(
            "reject the application (1383)",
            vec![on_application(&read, |group_id, application_id| {
                GroupFinderCall::RejectApplication {
                    group_id,
                    application_id,
                }
            })],
            Proof::Message(REJECT_APPLICATION_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
        wait_for(board, KEY_APPLIED_TO_WITHDRAW, "second application"),
        read_application(seat, &read, &handled, "to withdraw"),
        step(
            "give the applicant the application's id",
            vec![Act::Dynamic(Box::new(move |_| {
                posted.post(KEY_APPLICATION, noted.borrow().clone()?);
                Some(Ok(Vec::new()))
            }))],
            Proof::Sent,
            STEP_WAIT,
        ),
        wait_for(board, KEY_WITHDRAWN, "withdraws"),
        step(
            "the listing state (1091) shows no application",
            Vec::new(),
            Proof::Check(
                Box::new(|sight| {
                    let state = sight.world.group_finder()?;
                    state
                        .application_ids
                        .as_ref()
                        .is_none_or(|ids| ids.elements.is_empty())
                        .then_some(Ok(()))
                }),
                "an empty application list in slot 3".to_owned(),
            ),
            STEP_WAIT,
        ),
        wait_for(board, KEY_APPLIED_TO_JOIN, "last application"),
        read_application(seat, &read, &handled, "to accept"),
        step(
            "accept the application (3515)",
            vec![on_application(&read, |group_id, application_id| {
                GroupFinderCall::AcceptApplication {
                    group_id,
                    application_id,
                }
            })],
            Proof::Message(ACCEPT_APPLICATION_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
        wait_for(board, KEY_CONFIRMED, "invite confirm"),
        step(
            "the listing state (1091) shows both members",
            Vec::new(),
            Proof::Check(
                Box::new(|sight| {
                    let members = sight.world.group_finder()?.member_blobs.as_ref()?;
                    (members.elements.len() == JOINED_MEMBERS).then_some(Ok(()))
                }),
                format!("{JOINED_MEMBERS} member cards in the listing state"),
            ),
            STEP_WAIT,
        ),
        step(
            "turn the listing into a group (4723)",
            vec![
                finder_call(|| Some(GroupFinderCall::ConvertToGroup)),
                tell(board, KEY_CONVERT_ASKED, |_| String::new()),
            ],
            in_group(),
            OTHER_BOT_WAIT,
        ),
        create_listing("make a second listing", game_mode_crc),
        step(
            "tell the applicant of the second listing",
            vec![tell(board, KEY_RELISTED, |_| String::new())],
            Proof::Sent,
            STEP_WAIT,
        ),
        wait_for(board, KEY_SEEN_AGAIN, "list of the second listing"),
        step(
            "remove the second listing (1683)",
            vec![
                finder_call(|| Some(GroupFinderCall::RemoveGroup)),
                tell(board, KEY_REMOVED, |_| String::new()),
            ],
            Proof::Message(REMOVE_GROUP_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
    ]
}

/// The step in which the applicant lists the listings (1960) and finds the leader's; it keeps
/// its id in `listing`.
fn find_listing(
    seat: &GroupSeat,
    listing: &Rc<RefCell<Option<[u8; RAW_ID_LEN]>>>,
    game_mode_crc: u32,
    what: &str,
) -> Step {
    let seat = seat.clone();
    let found = Rc::clone(listing);
    step(
        format!("{what} (1960)"),
        vec![finder_call(move || {
            Some(GroupFinderCall::GetGroupList {
                filter_flag: LIST_FILTER,
                game_mode_crc,
                page: FIRST_PAGE,
            })
        })],
        Proof::Check(
            Box::new(move |sight| {
                let leader = seat_character(&seat, LEADER_SEAT)?;
                let groups = listed(sight.messages)?;
                Some(match listing_of(&groups, &leader) {
                    Some(id) => {
                        *found.borrow_mut() = Some(id);
                        Ok(())
                    }
                    None => Err(format!(
                        "the list (3461) holds {} listings, none of the leader",
                        groups.len()
                    )),
                })
            }),
            "a list (3461) that holds the leader's listing".to_owned(),
        ),
        STEP_WAIT,
    )
}

/// The application (3510, answered with 861) to listing `listing`; `key` tells the leader.
fn apply(
    board: &Arc<SystemsBoard>,
    listing: &Rc<RefCell<Option<[u8; RAW_ID_LEN]>>>,
    key: &'static str,
    what: &str,
) -> Step {
    let listing = Rc::clone(listing);
    step(
        format!("apply to the listing {what} (3510)"),
        vec![
            finder_call(move || {
                Some(GroupFinderCall::SubmitApplication {
                    group_id: (*listing.borrow())?,
                    role: APPLICANT_ROLE,
                })
            }),
            tell(board, key, |_| String::new()),
        ],
        Proof::Message(SUBMIT_APPLICATION_SUCCESS_TYPE_INDEX),
        STEP_WAIT,
    )
}

/// A proof that a Group Finder push that `wanted` takes came, described.
fn pushed(wanted: impl Fn(&GroupFinderPush) -> bool + 'static, described: &str) -> Proof {
    Proof::Check(
        Box::new(move |sight: &BotSight<'_>| {
            finder_pushes(sight.messages)
                .any(|push| wanted(&push))
                .then_some(Ok(()))
        }),
        described.to_owned(),
    )
}

fn applicant_steps(seat: &GroupSeat, board: &Arc<SystemsBoard>, game_mode_crc: u32) -> Vec<Step> {
    let listing: Rc<RefCell<Option<[u8; RAW_ID_LEN]>>> = Rc::default();
    let accepted: Rc<RefCell<Option<String>>> = Rc::default();
    let inspected = Rc::clone(&listing);
    let inspect_seat = seat.clone();
    let withdrawn_board = Arc::clone(board);
    let withdrawn_listing = Rc::clone(&listing);
    let invite = Rc::clone(&accepted);
    let confirm_listing = Rc::clone(&listing);
    let gone_seat = seat.clone();
    vec![
        wait_for(board, KEY_LISTED, "listing"),
        find_listing(seat, &listing, game_mode_crc, "find the leader's listing"),
        step(
            "inspect the listing (1147)",
            vec![finder_call(move || {
                Some(GroupFinderCall::GetGroup {
                    group_id: (*inspected.borrow())?,
                })
            })],
            Proof::Check(
                Box::new(move |sight| {
                    let leader = seat_character(&inspect_seat, LEADER_SEAT)?;
                    finder_pushes(sight.messages).find_map(|push| match push {
                        GroupFinderPush::GetGroupSuccess { members, .. } => Some(
                            if members
                                .iter()
                                .any(|member| member.character_id.eq_ignore_ascii_case(&leader))
                            {
                                Ok(())
                            } else {
                                Err("the listing's details (2010) lack the leader".to_owned())
                            },
                        ),
                        _ => None,
                    })
                }),
                "the listing's details (2010) with the leader".to_owned(),
            ),
            STEP_WAIT,
        ),
        apply(board, &listing, KEY_APPLIED_TO_REJECT, "first"),
        step(
            "the leader's reject comes (2985)",
            Vec::new(),
            pushed(
                |push| matches!(push, GroupFinderPush::ApplicationRejected { .. }),
                "an application rejected push (2985)",
            ),
            OTHER_BOT_WAIT,
        ),
        apply(board, &listing, KEY_APPLIED_TO_WITHDRAW, "again"),
        wait_for(board, KEY_APPLICATION, "read of the application"),
        step(
            "withdraw the application (3513)",
            vec![finder_call(move || {
                Some(GroupFinderCall::RemoveApplication {
                    group_id: (*withdrawn_listing.borrow())?,
                    application_id: withdrawn_board.get(KEY_APPLICATION)?,
                })
            })],
            Proof::Message(REMOVE_APPLICATION_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
        apply(
            board,
            &listing,
            KEY_APPLIED_TO_WITHDRAW_ALL,
            "to withdraw all",
        ),
        step(
            "withdraw all applications (1553)",
            vec![finder_call(|| Some(GroupFinderCall::RemoveAllApplications))],
            Proof::Message(REMOVE_ALL_APPLICATIONS_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
        step(
            "tell the leader the applications are withdrawn",
            vec![tell(board, KEY_WITHDRAWN, |_| String::new())],
            Proof::Sent,
            STEP_WAIT,
        ),
        apply(board, &listing, KEY_APPLIED_TO_JOIN, "to join"),
        step(
            "the leader's accept comes (3485)",
            Vec::new(),
            Proof::Check(
                Box::new(move |sight| {
                    let id = finder_pushes(sight.messages).find_map(|push| match push {
                        GroupFinderPush::ApplicationAccepted { application_id, .. } => {
                            Some(application_id)
                        }
                        _ => None,
                    })?;
                    *accepted.borrow_mut() = Some(id);
                    Some(Ok(()))
                }),
                "an application accepted push (3485)".to_owned(),
            ),
            OTHER_BOT_WAIT,
        ),
        step(
            "confirm the invite (105)",
            vec![
                finder_call(move || {
                    Some(GroupFinderCall::ConfirmApplicationInvite {
                        group_id: (*confirm_listing.borrow())?,
                        application_id: invite.borrow().clone()?,
                        role: APPLICANT_ROLE,
                    })
                }),
                tell(board, KEY_CONFIRMED, |_| String::new()),
            ],
            Proof::Message(CONFIRM_APPLICATION_INVITE_SUCCESS_TYPE_INDEX),
            STEP_WAIT,
        ),
        wait_for(board, KEY_CONVERT_ASKED, "start of the turn into a group"),
        step(
            "confirm the turn into a group (4739)",
            vec![finder_call(|| Some(GroupFinderCall::ConfirmConvertToGroup))],
            in_group(),
            OTHER_BOT_WAIT,
        ),
        wait_for(board, KEY_RELISTED, "second listing"),
        find_listing(seat, &listing, game_mode_crc, "find the second listing"),
        step(
            "tell the leader the second listing was seen",
            vec![tell(board, KEY_SEEN_AGAIN, |_| String::new())],
            Proof::Sent,
            STEP_WAIT,
        ),
        wait_for(board, KEY_REMOVED, "removal of the second listing"),
        step(
            "list again (1960): the removed listing is gone",
            vec![
                Act::Pause(crate::systems::READ_PAUSE),
                finder_call(move || {
                    Some(GroupFinderCall::GetGroupList {
                        filter_flag: LIST_FILTER,
                        game_mode_crc,
                        page: FIRST_PAGE,
                    })
                }),
            ],
            Proof::Check(
                Box::new(move |sight| {
                    let leader = seat_character(&gone_seat, LEADER_SEAT)?;
                    let groups = listed(sight.messages)?;
                    Some(if listing_of(&groups, &leader).is_none() {
                        Ok(())
                    } else {
                        Err("the list (3461) still holds the removed listing".to_owned())
                    })
                }),
                "a list (3461) without the leader's listing".to_owned(),
            ),
            STEP_WAIT,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_messages::FullList;
    use nw_messages::platform_account::NO_PLATFORM_TYPE;
    use nw_messages::social::CharacterRef;
    use nw_messages::social::group_finder::{GroupFinderListEntryTail, GroupFinderMemberBlob};

    const APPLICANT: &str = "00000000-0000-4000-8000-000000000002";
    const OTHER: &str = "00000000-0000-4000-8000-000000000003";
    const FIRST_ID: &str = "00000000-0000-4000-8000-00000000000a";
    const SECOND_ID: &str = "00000000-0000-4000-8000-00000000000b";
    const LEADER_BYTES: [u8; RAW_ID_LEN] = [0x11; RAW_ID_LEN];
    const LISTING: [u8; RAW_ID_LEN] = [0x22; RAW_ID_LEN];

    fn card(character: &str) -> GroupFinderMemberBlob {
        GroupFinderMemberBlob {
            character_id: character.to_owned(),
            platform_id_kind: NO_PLATFORM_TYPE,
            platform_id: String::new(),
            role: APPLICANT_ROLE,
            level: 1,
            gear_score: 0,
            icon: [0; nw_messages::social::ICON_LEN],
        }
    }

    fn applications(entries: &[(&str, &str)]) -> GroupFinderGroupDataState {
        GroupFinderGroupDataState {
            application_ids: Some(FullList::first(
                entries.iter().map(|(id, _)| (*id).to_owned()).collect(),
            )),
            application_member_blobs: Some(FullList::first(
                entries.iter().map(|(_, who)| card(who)).collect(),
            )),
            ..GroupFinderGroupDataState::default()
        }
    }

    #[test]
    fn the_leader_reads_the_applicants_newest_application_from_slot_3() {
        let state = applications(&[(FIRST_ID, OTHER), (SECOND_ID, APPLICANT)]);
        assert_eq!(
            application_of(&state, &APPLICANT.to_uppercase(), &[]).as_deref(),
            Some(SECOND_ID)
        );
        assert_eq!(
            application_of(&state, APPLICANT, &[SECOND_ID.to_owned()]),
            None,
            "a handled application is not read again"
        );
        assert_eq!(
            application_of(&GroupFinderGroupDataState::default(), APPLICANT, &[]),
            None
        );
    }

    #[test]
    fn the_applicant_finds_the_listing_of_its_leader() {
        let entry = GroupFinderGroupListEntry {
            group_id: LISTING,
            metadata: listing_metadata(0),
            members: Vec::new(),
            world_name: String::new(),
            leader_id: CharacterRef(Some(LEADER_BYTES)),
            tail: GroupFinderListEntryTail::default(),
        };
        let leader = character_text(LEADER_BYTES);
        assert_eq!(
            listing_of(std::slice::from_ref(&entry), &leader),
            Some(LISTING)
        );
        assert_eq!(listing_of(&[entry], APPLICANT), None);
        assert_eq!(listing_of(&[], &leader), None);
    }

    #[test]
    fn a_listing_carries_the_retail_flags_and_the_game_mode() {
        const CRC: u32 = 0x1234_5678;
        let metadata = listing_metadata(CRC);
        assert_eq!(metadata.game_mode_crc, CRC);
        assert_eq!(metadata.flags, LISTING_FLAGS);
        assert_eq!(metadata.tail_flags, LISTING_TAIL_FLAGS);
        assert_eq!(metadata.title, LISTING_TITLE);
    }
}
