// SPDX-License-Identifier: AGPL-3.0-or-later
//! GM chat commands for a player who is on another sim: another block, another layer or an
//! instance. The sim of the game master sends the line to every sim of the world
//! ([`nw_bus::subject::sims_admin`]); the sim that has the named player runs it and answers, and
//! the others stay silent. `!tp <player>` answers with the player's place: the game master goes
//! there, on the player's layer.

use nw_bus::{AdminAction, AdminReply, ConnectionRef};

use super::gm_chat::{Command, Outcome, answer_lines, read};
use super::{Player, SimWorld};

/// What the sim of a named player does with a line of another sim.
#[derive(Debug, PartialEq, Eq)]
pub enum Elsewhere {
    /// The answer.
    Reply(AdminReply),
    /// Kick the player with this entity number and answer.
    Kick(u64),
}

impl SimWorld {
    /// Runs the GM chat line `line` of another sim for the player named `name` at `now_ms`.
    /// `None` when that player is not here: another sim answers.
    pub fn line_from_elsewhere(
        &mut self,
        name: &str,
        line: &str,
        now_ms: u64,
    ) -> Option<Elsewhere> {
        let entity = self.player_named(name)?;
        let number = self.world.get::<Player>(entity)?.number;
        let command = match read(line)? {
            Ok(command) => command,
            Err(usage) => return Some(Elsewhere::Reply(AdminReply::Lines { lines: vec![usage] })),
        };
        tracing::info!(entity = number, %line, "GM chat command from another sim");
        if let Command::TeleportToPlayer { .. } = command {
            let at = self.point_of(entity)?;
            return Some(Elsewhere::Reply(AdminReply::Place {
                at,
                layer: self.settings.layer,
            }));
        }
        Some(match self.run_gm_chat(entity, number, command, now_ms) {
            Outcome::Lines(lines) => Elsewhere::Reply(AdminReply::Lines { lines }),
            Outcome::Kick(entity) => Elsewhere::Kick(entity),
        })
    }

    /// Answers the game master of `connection` with what the other sims said to its line: `None`
    /// when no sim has the named player.
    pub fn answered_elsewhere(
        &mut self,
        connection: &ConnectionRef,
        reply: Option<AdminReply>,
        now_ms: u64,
    ) {
        let reply = match reply {
            Some(AdminReply::Place { at, layer }) => {
                let Some(number) = self
                    .by_connection
                    .get(connection)
                    .and_then(|entity| self.world.get::<Player>(*entity))
                    .map(|player| player.number)
                else {
                    return;
                };
                match layer {
                    Some(_) => self.admin_action(
                        &AdminAction::TeleportPlayer {
                            entity: number,
                            to: at,
                            layer,
                        },
                        now_ms,
                    ),
                    None => AdminReply::Failed {
                        reason: IN_AN_INSTANCE.to_owned(),
                    },
                }
            }
            Some(reply) => reply,
            None => AdminReply::NotMine,
        };
        self.answer_gm_chat(connection, answer_lines(reply));
    }
}

/// The answer to `!tp <player>` for a player in an instance: only its members have a way in.
const IN_AN_INSTANCE: &str = "That player is in an instance.";

#[cfg(test)]
mod tests {
    use nw_bus::{LayerId, Point};
    use nw_protocol::gm_text::DONE;

    use super::*;
    use crate::world::gm_chat::GmChat;
    use crate::world::gm_chat::tests::{GM, PLAYER, answers, chat, world};
    use crate::world::tests::{NOW, connection};

    #[test]
    fn a_line_for_a_player_who_is_not_here_goes_to_the_other_sims() {
        let mut here = world();
        for line in ["!coins 9 Someone", "!tp Someone", "!kick Someone"] {
            assert_eq!(
                chat(&mut here, GM, line),
                Some(GmChat::Elsewhere {
                    name: "Someone".to_owned(),
                    line: line.to_owned(),
                })
            );
        }
        let name = format!("player{PLAYER}");
        assert_eq!(
            here.line_from_elsewhere("Someone", "!heal Someone", NOW),
            None
        );
        let line = format!("!coins 9 {name}");
        assert_eq!(
            here.line_from_elsewhere(&name, &line, NOW),
            Some(Elsewhere::Reply(AdminReply::Lines {
                lines: vec![DONE.to_owned()]
            }))
        );
        assert!(matches!(
            here.line_from_elsewhere(&name, &format!("!kick {name}"), NOW),
            Some(Elsewhere::Kick(_))
        ));
        assert!(matches!(
            here.line_from_elsewhere(&name, &format!("!tp {name}"), NOW),
            Some(Elsewhere::Reply(AdminReply::Place { .. }))
        ));
    }

    #[test]
    fn the_game_master_hears_what_the_other_sim_said() {
        let mut here = world();
        let who = connection(GM);
        let mut heard = |here: &mut SimWorld, reply| {
            here.answered_elsewhere(&who, reply, NOW);
            answers(here, GM).pop().expect("an answer").body
        };
        let lines = vec!["state".to_owned()];
        assert_eq!(heard(&mut here, Some(AdminReply::Lines { lines })), "state");
        let nobody = heard(&mut here, None);
        assert_eq!(nobody, answer_lines(AdminReply::NotMine)[0]);
        let at = Point {
            x: 1.0,
            y: 1.0,
            z: 0.0,
        };
        let place = |layer| Some(AdminReply::Place { at, layer });
        assert_eq!(heard(&mut here, place(None)), IN_AN_INSTANCE);
        assert_eq!(heard(&mut here, place(Some(LayerId::FIRST))), DONE);
    }
}
