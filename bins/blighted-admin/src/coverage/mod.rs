// SPDX-License-Identifier: AGPL-3.0-or-later
//! Coverage: one row per message type and side. Retail comes from the capture index (`type`
//! lines of retail ledgers, `catalog-packet` lines for types no ledger has); our server comes
//! from the sims' wire counts (`sim::wire_counts`), never from the code; the proof comes from
//! retail-bot runs (a passing `report.tsv` and the types of its `bot-ledger.bin`). Also the
//! list of what to record next.

pub mod api;
pub mod judge;
pub mod maps;
pub mod spots;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::captures::catalog::is_retail;
use crate::live::state::WireTotals;

/// The capture index line of one ledger.
const LEDGER_LINE: &str = "ledger";
/// The capture index line of one type of one ledger.
const TYPE_LINE: &str = "type";
/// The capture index line of one packet catalog type.
const CATALOG_LINE: &str = "catalog-packet";
/// The capture index line of one type's totals over every ledger.
const TOTAL_LINE: &str = "total";
/// `total` line side of a bundle member class: a replicated state inside a bundle, not a
/// message type.
const MEMBER_MARK: &str = "M";
/// The name end of a bundle member class (the packet catalog lists them with the types).
const MEMBER_SUFFIX: &str = "ReplicatedState";
/// `type` line side: server to client.
const SERVER_MARK: &str = "S";
/// `type` line side: client to server.
const CLIENT_MARK: &str = "C";
/// Packet catalog directions.
const CATALOG_CLIENT: &str = "c2s";
const CATALOG_SERVER: &str = "s2c";
const CATALOG_BOTH: &str = "both";
/// `ledger` line columns (0 = the line kind).
const LEDGER_ID: usize = 1;
const LEDGER_SECONDS: usize = 7;
const LEDGER_NAME: usize = 9;
const LEDGER_SAME_AS: usize = 12;
/// `type` line columns.
const TYPE_ID: usize = 1;
const TYPE_SIDE: usize = 2;
const TYPE_INDEX: usize = 3;
const TYPE_NAME: usize = 4;
const TYPE_COUNT: usize = 5;
/// `total` line columns.
const TOTAL_SIDE: usize = 1;
const TOTAL_INDEX: usize = 2;
/// `catalog-packet` line columns.
const CATALOG_INDEX: usize = 1;
const CATALOG_NAME: usize = 2;
const CATALOG_ACTIVITY: usize = 4;
const CATALOG_DIRECTION: usize = 5;
const CATALOG_WHAT: usize = 6;
/// The sim's `way` labels (`sim::wire_counts::Way`).
const HANDLED: &str = "handled";
const IGNORED: &str = "ignored";
const UNREAD: &str = "unread";
const SENT: &str = "sent";
/// A type with fewer retail sessions than this is on the record-next list.
const ENOUGH_SESSIONS: u32 = 3;
/// The most types on the record-next list.
const NEXT_LIMIT: usize = 20;
/// The messages of one type a recording should add.
const WANTED_MESSAGES: u64 = 20;
const SECONDS_PER_MINUTE: u64 = 60;
/// The packet catalog activity that names no activity.
const NO_ACTIVITY: &str = "Other";

/// Who sends a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The client sends it; our server handles it.
    Client,
    /// The server sends it.
    Server,
    /// No ledger, catalog or sim count says.
    Unknown,
}

/// Where a type came most often in one retail ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Spot {
    /// The ledger's name (the place or activity), else its id.
    pub name: String,
    /// The ledger's length.
    pub seconds: u64,
    /// The type's messages in it.
    pub count: u64,
}

/// What the retail captures hold of one type and side.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Retail {
    /// Retail ledgers with it (a ledger with the same bytes as an earlier one is not counted).
    pub sessions: u32,
    /// Its messages in them.
    pub messages: u64,
    /// The ledger with the most of it per second.
    pub best: Option<Spot>,
}

/// What the packet catalog says of a type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hint {
    /// What the player does when it comes.
    pub activity: String,
    /// What it is, in one line.
    pub what: String,
}

/// The parts of the capture index coverage uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureCounts {
    /// Retail ledgers read.
    pub ledgers: u32,
    /// Their ids, sorted.
    pub recordings: Vec<String>,
    /// By side and type.
    pub retail: BTreeMap<(Side, u64), Retail>,
    /// Class names by type.
    pub names: BTreeMap<u64, String>,
    /// Packet catalog sides by message type (bundle member classes left out): a catalog type no
    /// ledger has still gets a row.
    pub catalog_sides: BTreeMap<u64, Vec<Side>>,
    /// Packet catalog hints by type.
    pub hints: BTreeMap<u64, Hint>,
}

struct LedgerInfo {
    name: String,
    seconds: u64,
}

fn column<'a>(fields: &[&'a str], index: usize) -> &'a str {
    fields.get(index).copied().unwrap_or_default()
}

fn side_of_mark(mark: &str) -> Option<Side> {
    match mark {
        SERVER_MARK => Some(Side::Server),
        CLIENT_MARK => Some(Side::Client),
        _ => None,
    }
}

fn catalog_sides(direction: &str) -> Vec<Side> {
    match direction {
        CATALOG_CLIENT => vec![Side::Client],
        CATALOG_SERVER => vec![Side::Server],
        CATALOG_BOTH => vec![Side::Client, Side::Server],
        _ => vec![Side::Unknown],
    }
}

impl CaptureCounts {
    /// The counts of the capture index `text`. Ledgers that are not retail and ledgers with the
    /// same bytes as an earlier one are left out.
    pub fn parse(text: &str) -> Self {
        let mut counts = Self::default();
        let mut ledgers: BTreeMap<&str, LedgerInfo> = BTreeMap::new();
        let mut members: BTreeSet<u64> = BTreeSet::new();
        for line in text.lines() {
            let Some((kind, _)) = line.split_once('\t') else {
                continue;
            };
            if ![LEDGER_LINE, TYPE_LINE, CATALOG_LINE, TOTAL_LINE].contains(&kind) {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            match kind {
                LEDGER_LINE => {
                    let id = column(&fields, LEDGER_ID);
                    if is_retail(id) && column(&fields, LEDGER_SAME_AS).is_empty() {
                        let name = column(&fields, LEDGER_NAME);
                        ledgers.insert(
                            id,
                            LedgerInfo {
                                name: if name.is_empty() { id } else { name }.to_owned(),
                                seconds: column(&fields, LEDGER_SECONDS).parse().unwrap_or(0),
                            },
                        );
                    }
                }
                TYPE_LINE => {
                    let Some(ledger) = ledgers.get(column(&fields, TYPE_ID)) else {
                        continue;
                    };
                    let (Some(side), Ok(index), Ok(count)) = (
                        side_of_mark(column(&fields, TYPE_SIDE)),
                        column(&fields, TYPE_INDEX).parse::<u64>(),
                        column(&fields, TYPE_COUNT).parse::<u64>(),
                    ) else {
                        continue;
                    };
                    counts
                        .names
                        .entry(index)
                        .or_insert_with(|| column(&fields, TYPE_NAME).to_owned());
                    let retail = counts.retail.entry((side, index)).or_default();
                    retail.sessions += 1;
                    retail.messages += count;
                    let spot = Spot {
                        name: ledger.name.clone(),
                        seconds: ledger.seconds,
                        count,
                    };
                    if retail.best.as_ref().is_none_or(|best| denser(&spot, best)) {
                        retail.best = Some(spot);
                    }
                }
                TOTAL_LINE => {
                    if column(&fields, TOTAL_SIDE) == MEMBER_MARK
                        && let Ok(index) = column(&fields, TOTAL_INDEX).parse::<u64>()
                    {
                        members.insert(index);
                    }
                }
                _ => {
                    let Ok(index) = column(&fields, CATALOG_INDEX).parse::<u64>() else {
                        continue;
                    };
                    let name = column(&fields, CATALOG_NAME);
                    if name.ends_with(MEMBER_SUFFIX) {
                        members.insert(index);
                    }
                    counts.names.entry(index).or_insert_with(|| name.to_owned());
                    counts
                        .catalog_sides
                        .insert(index, catalog_sides(column(&fields, CATALOG_DIRECTION)));
                    counts.hints.insert(
                        index,
                        Hint {
                            activity: column(&fields, CATALOG_ACTIVITY).to_owned(),
                            what: column(&fields, CATALOG_WHAT).to_owned(),
                        },
                    );
                }
            }
        }
        counts
            .catalog_sides
            .retain(|index, _| !members.contains(index));
        counts.ledgers = u32::try_from(ledgers.len()).unwrap_or(u32::MAX);
        counts.recordings = ledgers.into_keys().map(str::to_owned).collect();
        counts
    }
}

/// True when `spot` has more messages per second than `best` (a ledger with no length counts
/// as one second).
fn denser(spot: &Spot, best: &Spot) -> bool {
    u128::from(spot.count) * u128::from(best.seconds.max(1))
        > u128::from(best.count) * u128::from(spot.seconds.max(1))
}

/// The retail-bot proof of one type and side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Judge {
    /// In a run that passed, and in no run that failed.
    Passed,
    /// In a run that failed.
    Failed,
    /// In no judged run.
    NotJudged,
}

/// The class of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// No retail ledger has it.
    MissingCapture,
    /// Retail has it; no sim handled or sent it since it started.
    MissingCode,
    /// Retail has it and a sim handled or sent it; no passing judge run has it.
    DoneWithoutProof,
    /// Retail has it, a sim handled or sent it and a passing judge run has it.
    Done,
    /// Retail has it; no sim metrics page shows counts, so our side is Unknown.
    ServerNotRead,
}

/// One row: one type and side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// Who sends it.
    pub side: Side,
    /// The type's file slot.
    pub index: u64,
    /// Its class name, when known.
    pub name: Option<String>,
    /// Retail ledgers with it.
    pub sessions: u32,
    /// Its messages in them.
    pub messages: u64,
    /// Client messages of it the sims handled.
    pub handled: u64,
    /// Client messages of it the sims do not read.
    pub ignored: u64,
    /// Client messages of it whose body did not read.
    pub unread: u64,
    /// Server messages of it the sims sent.
    pub sent: u64,
    /// The class.
    pub class: Class,
    /// The retail-bot proof.
    pub judge: Judge,
}

/// The types of the judged retail-bot runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgeTypes {
    /// Runs read.
    pub runs: u32,
    /// Types of runs that passed.
    pub passed: BTreeSet<(Side, u64)>,
    /// Types of runs that failed.
    pub failed: BTreeSet<(Side, u64)>,
}

impl JudgeTypes {
    fn of(&self, key: (Side, u64)) -> Judge {
        if self.failed.contains(&key) {
            Judge::Failed
        } else if self.passed.contains(&key) {
            Judge::Passed
        } else {
            Judge::NotJudged
        }
    }
}

fn wire(wire: &WireTotals, way: &str, index: u64) -> u64 {
    wire.counts
        .get(&(way.to_owned(), index.to_string()))
        .copied()
        .unwrap_or(0)
}

/// Every row, by side and type: each type a retail ledger, the packet catalog or a sim count
/// names.
pub fn rows(counts: &CaptureCounts, totals: &WireTotals, judges: &JudgeTypes) -> Vec<Row> {
    let mut keys: BTreeSet<(Side, u64)> = counts.retail.keys().copied().collect();
    for (index, sides) in &counts.catalog_sides {
        for side in sides {
            let known = counts.retail.contains_key(&(Side::Client, *index))
                || counts.retail.contains_key(&(Side::Server, *index));
            if !(*side == Side::Unknown && known) {
                keys.insert((*side, *index));
            }
        }
    }
    for (way, kind) in totals.counts.keys() {
        let Ok(index) = kind.parse::<u64>() else {
            continue;
        };
        let side = if way == SENT {
            Side::Server
        } else {
            Side::Client
        };
        keys.remove(&(Side::Unknown, index));
        keys.insert((side, index));
    }
    keys.into_iter()
        .map(|(side, index)| {
            let retail = counts
                .retail
                .get(&(side, index))
                .cloned()
                .unwrap_or_default();
            let handled = wire(totals, HANDLED, index);
            let sent = wire(totals, SENT, index);
            let ours = match side {
                Side::Client => handled,
                Side::Server => sent,
                Side::Unknown => 0,
            };
            let judge = judges.of((side, index));
            let class = if retail.sessions == 0 {
                Class::MissingCapture
            } else if totals.pages.is_empty() {
                Class::ServerNotRead
            } else if ours == 0 {
                Class::MissingCode
            } else if judge == Judge::Passed {
                Class::Done
            } else {
                Class::DoneWithoutProof
            };
            Row {
                side,
                index,
                name: counts.names.get(&index).cloned(),
                sessions: retail.sessions,
                messages: retail.messages,
                handled,
                ignored: wire(totals, IGNORED, index),
                unread: wire(totals, UNREAD, index),
                sent,
                class,
                judge,
            }
        })
        .collect()
}

/// One type to record next, with plain steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NextRecording {
    /// Who sends it.
    pub side: Side,
    /// The type's file slot.
    pub index: u64,
    /// Its class name, when known.
    pub name: Option<String>,
    /// Retail ledgers with it now.
    pub sessions: u32,
    /// What to do.
    pub steps: String,
    /// Where retail saw it, once the spots are read.
    pub go_to: Option<String>,
}

/// The minutes of the ledger `spot` that held [`WANTED_MESSAGES`] messages, at least one.
fn minutes_for(spot: &Spot) -> u64 {
    let seconds = spot.seconds.max(1) * WANTED_MESSAGES / spot.count.max(1);
    seconds.div_ceil(SECONDS_PER_MINUTE).max(1)
}

fn steps(row: &Row, counts: &CaptureCounts) -> String {
    let best = counts
        .retail
        .get(&(row.side, row.index))
        .and_then(|retail| retail.best.as_ref());
    let hint = counts.hints.get(&row.index);
    match (best, hint) {
        (Some(spot), _) => format!(
            "Go where it was recorded before: {}. It came {} times in {} min there. Record \
             about {} min there.",
            spot.name,
            spot.count,
            spot.seconds.div_ceil(SECONDS_PER_MINUTE),
            minutes_for(spot)
        ),
        (None, Some(hint)) if !hint.activity.is_empty() && hint.activity != NO_ACTIVITY => {
            format!(
                "No retail recording has it yet. Do this: {}. {} Record until it comes once, \
                 then record it again in another place.",
                hint.activity, hint.what
            )
        }
        (None, Some(hint)) if !hint.what.is_empty() => format!(
            "No retail recording has it yet. What it is: {} Do that in the game and record \
             until it comes once.",
            hint.what
        ),
        _ => format!(
            "No retail recording has it yet, and nothing says where it comes. Play the part of \
             the game its name points to ({}) and record.",
            row.name.as_deref().unwrap_or("no name")
        ),
    }
}

/// The types to record next: those with fewer than [`ENOUGH_SESSIONS`] retail ledgers and a
/// known side, in two groups of [`NEXT_LIMIT`] at most: the types no ledger has, then the types
/// a few ledgers have (their spots say where to record them again). In each group, fewest
/// ledgers first; among those, the types our sims met most (players send them to us, so
/// retail's answer is wanted most), then the fewest retail messages (the widest range of what
/// retail does).
pub fn record_next(rows: &[Row], counts: &CaptureCounts) -> Vec<NextRecording> {
    let mut wanted: Vec<&Row> = rows
        .iter()
        .filter(|row| row.side != Side::Unknown && row.sessions < ENOUGH_SESSIONS)
        .collect();
    wanted.sort_by_key(|row| {
        let ours = row.handled + row.ignored + row.unread + row.sent;
        (
            row.sessions,
            std::cmp::Reverse(ours),
            row.messages,
            row.index,
        )
    });
    let never = wanted
        .iter()
        .filter(|row| row.sessions == 0)
        .take(NEXT_LIMIT);
    let few = wanted
        .iter()
        .filter(|row| row.sessions > 0)
        .take(NEXT_LIMIT);
    never
        .chain(few)
        .map(|row| NextRecording {
            side: row.side,
            index: row.index,
            name: row.name.clone(),
            sessions: row.sessions,
            steps: steps(row, counts),
            go_to: None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up capture index: two retail ledgers, one copy, one test-server ledger and two
    /// catalog types.
    const INDEX: &str = "# capindex format 5\n\
ledger\tretail/a/ledger.bin\t1\t1\tc\t1\t1\t600\t\tFirst Town\tpost\t2026\t\n\
ledger\tretail/b/ledger.bin\t1\t1\tc\t1\t1\t60\t\t\tpost\t2026\t\n\
ledger\tretail/c/ledger.bin\t1\t1\tc\t1\t1\t60\t\tCopy\tpost\t2026\tretail/a/ledger.bin\n\
ledger\tNot Retail Captures/d/ledger.bin\t1\t1\tc\t1\t1\t60\t\tTest\tpost\t2026\t\n\
type\tretail/a/ledger.bin\tC\t1589\tMoveMsg\t100\n\
type\tretail/b/ledger.bin\tC\t1589\tMoveMsg\t50\n\
type\tretail/a/ledger.bin\tS\t2071\tDamageMsg\t10\n\
type\tNot Retail Captures/d/ledger.bin\tS\t2071\tDamageMsg\t99\n\
type\tretail/c/ledger.bin\tS\t2071\tDamageMsg\t99\n\
text\tretail/a/ledger.bin\t3\thello\n\
catalog-packet\t2071\tDamageMsg\tsolved\tCombat\ts2c\tA hit.\t\n\
catalog-packet\t3000\tFishMsg\twanted\tFishing\tc2s\tA cast.\t\n\
catalog-packet\t3001\tOddMsg\twanted\t\tunknown\t\t\n\
catalog-packet\t3002\tWatchMsg\twanted\tOther\tc2s\tWatches a player.\t\n\
catalog-packet\t10\tMB::CardReplicatedState\tsolved\tLogin\ts2c\tA card.\t\n\
catalog-packet\t12\tMB::Other\tsolved\tLogin\ts2c\tA part.\t\n\
total\tM\t12\tMB::Other\t5\t1\n";

    fn totals(pages: bool, counts: &[(&str, u64, u64)]) -> WireTotals {
        WireTotals {
            pages: if pages {
                vec!["http://sim/metrics".to_owned()]
            } else {
                Vec::new()
            },
            since_unix_ms: pages.then_some(1),
            counts: counts
                .iter()
                .map(|(way, index, count)| (((*way).to_owned(), index.to_string()), *count))
                .collect(),
        }
    }

    fn row(rows: &[Row], side: Side, index: u64) -> &Row {
        rows.iter()
            .find(|row| row.side == side && row.index == index)
            .expect("row")
    }

    #[test]
    fn the_index_counts_retail_ledgers_once() {
        let counts = CaptureCounts::parse(INDEX);
        assert_eq!(counts.ledgers, 2);
        assert_eq!(
            counts.recordings,
            ["retail/a/ledger.bin", "retail/b/ledger.bin"]
        );
        let moves = &counts.retail[&(Side::Client, 1589)];
        assert_eq!((moves.sessions, moves.messages), (2, 150));
        let best = moves.best.as_ref().expect("best");
        assert_eq!(
            (best.name.as_str(), best.count),
            ("retail/b/ledger.bin", 50)
        );
        let hits = &counts.retail[&(Side::Server, 2071)];
        assert_eq!((hits.sessions, hits.messages), (1, 10));
        assert_eq!(counts.catalog_sides[&3001], vec![Side::Unknown]);
        assert_eq!(counts.hints[&3000].activity, "Fishing");
        assert!(
            !counts.catalog_sides.contains_key(&10),
            "a member class by its name"
        );
        assert!(
            !counts.catalog_sides.contains_key(&12),
            "a member class by its total line"
        );
    }

    #[test]
    fn each_row_gets_its_class_and_judge_mark() {
        let counts = CaptureCounts::parse(INDEX);
        let judges = JudgeTypes {
            runs: 1,
            passed: BTreeSet::from([(Side::Client, 1589)]),
            failed: BTreeSet::new(),
        };
        let wire = totals(
            true,
            &[(HANDLED, 1589, 5), (IGNORED, 3000, 2), (SENT, 2071, 0)],
        );
        let judged = rows(&counts, &wire, &judges);
        assert_eq!(row(&judged, Side::Client, 1589).class, Class::Done);
        assert_eq!(row(&judged, Side::Server, 2071).class, Class::MissingCode);
        let fish = row(&judged, Side::Client, 3000);
        assert_eq!((fish.class, fish.ignored), (Class::MissingCapture, 2));
        assert_eq!(
            row(&judged, Side::Unknown, 3001).class,
            Class::MissingCapture
        );
        let unjudged = rows(
            &counts,
            &totals(true, &[(HANDLED, 1589, 5)]),
            &JudgeTypes::default(),
        );
        let moves = row(&unjudged, Side::Client, 1589);
        assert_eq!(
            (moves.class, moves.judge),
            (Class::DoneWithoutProof, Judge::NotJudged)
        );
        let unread = rows(&counts, &totals(false, &[]), &JudgeTypes::default());
        assert_eq!(row(&unread, Side::Client, 1589).class, Class::ServerNotRead);
    }

    #[test]
    fn a_failed_run_wins_over_a_passed_one() {
        let key = (Side::Client, 1589);
        let judges = JudgeTypes {
            runs: 2,
            passed: BTreeSet::from([key]),
            failed: BTreeSet::from([key]),
        };
        assert_eq!(judges.of(key), Judge::Failed);
    }

    #[test]
    fn record_next_puts_the_fewest_sessions_and_our_types_first_with_steps() {
        let counts = CaptureCounts::parse(INDEX);
        let wire = totals(true, &[(IGNORED, 3000, 2)]);
        let listed = rows(&counts, &wire, &JudgeTypes::default());
        let next = record_next(&listed, &counts);
        let order: Vec<u64> = next.iter().map(|step| step.index).collect();
        assert_eq!(order, vec![3000, 3002, 2071, 1589]);
        let many: Vec<Row> = (0..2 * NEXT_LIMIT as u64)
            .map(|index| Row {
                index,
                side: Side::Client,
                sessions: 1,
                ..listed[0].clone()
            })
            .collect();
        let none_seen: Vec<Row> = many
            .iter()
            .map(|row| Row {
                sessions: 0,
                ..row.clone()
            })
            .collect();
        let both: Vec<Row> = none_seen.into_iter().chain(many).collect();
        let grouped = record_next(&both, &counts);
        assert_eq!(
            grouped.len(),
            2 * NEXT_LIMIT,
            "each group keeps its own limit"
        );
        assert_eq!(grouped[NEXT_LIMIT - 1].sessions, 0);
        assert!(grouped[NEXT_LIMIT].sessions > 0);
        assert!(next[1].steps.contains("What it is: Watches a player."));
        assert!(next[0].steps.contains("Do this: Fishing. A cast."));
        assert!(next[2].steps.contains("First Town"));
        assert!(next[2].steps.contains("Record about 20 min"));
    }

    #[test]
    fn a_recording_needs_at_least_one_minute() {
        let spot = Spot {
            name: "x".to_owned(),
            seconds: 60,
            count: 600,
        };
        assert_eq!(minutes_for(&spot), 1);
    }
}
