// SPDX-License-Identifier: AGPL-3.0-or-later
//! The leaderboard screen: a player's client reads a board with two web requests to the stats
//! service, the page of the best and the rows of its own ids (retail captures
//! `Hive_leaderboards` and `Check_Leaderboard`; note
//! `docs/re/2026-09-18-leaderboards-and-analytics.md`). Each answer is held against the shape
//! those captures show.

use reqwest::Client;
use serde::Deserialize;
use serde_json::json;

use crate::fleet::Check;

/// The path of the boards: the game alias and the namespace of both captures.
const BOARDS_PATH: &str = "new-world/pc/leaderboards";
/// The page the client asks for.
const PAGE_QUERY: &str = "pageNumber=1&pageSize=100";
const PAGE_SIZE: usize = 100;
/// The boards whose lowest value is the best start with this.
const LOWEST_FIRST: &str = "min-";
/// An id no character has: its row has no value and no rank.
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

/// One answer of the stats service.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Board {
    leaderboard_entries: Vec<Row>,
    leaderboard_size: Option<usize>,
}

/// One row of a [`Board`].
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    value: Option<f64>,
    entity_id: String,
    rank: Option<u64>,
}

/// Reads the board `board` of the service at `game_url` as the client does; one check for the
/// page and one for the rows of ids.
pub async fn read_board(http: &Client, game_url: &str, board: &str) -> Vec<Check> {
    let url = format!("{game_url}/{BOARDS_PATH}/{board}");
    let page = answer(http.get(format!("{url}?{PAGE_QUERY}"))).await;
    let rows = answer(http.post(url).json(&json!({ "entityIds": [NOBODY] }))).await;
    vec![
        Check {
            name: "the page of a leaderboard reads as on retail",
            passed: page.is_some_and(|page| is_page(&page, board.starts_with(LOWEST_FIRST))),
        },
        Check {
            name: "an id with no value has an empty row on a leaderboard",
            passed: rows.is_some_and(|rows| is_empty_row(&rows)),
        },
    ]
}

/// The board in the answer to `request`; `None` when none came.
async fn answer(request: reqwest::RequestBuilder) -> Option<Board> {
    let reply = request.send().await.ok()?.error_for_status().ok()?;
    reply.json().await.ok()
}

/// Whether `page` is one page in order: every row has a value and a rank, and no row is better
/// than the one before it.
fn is_page(page: &Board, lowest_first: bool) -> bool {
    let rows = &page.leaderboard_entries;
    let ranked: Option<Vec<(f64, u64)>> = rows.iter().map(|row| row.value.zip(row.rank)).collect();
    let in_order = ranked.is_some_and(|ranked| {
        ranked.is_sorted_by(|(value, rank), (next, next_rank)| {
            let falls = if lowest_first {
                value <= next
            } else {
                value >= next
            };
            falls && rank <= next_rank
        })
    });
    in_order
        && rows.len() <= PAGE_SIZE
        && page.leaderboard_size.is_some_and(|size| size >= rows.len())
}

/// Whether `rows` is the one row of [`NOBODY`].
fn is_empty_row(rows: &Board) -> bool {
    matches!(
        rows.leaderboard_entries.as_slice(),
        [Row { value: None, entity_id, rank: None }] if entity_id == NOBODY
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(text: &str) -> Board {
        serde_json::from_str(text).expect("a board")
    }

    #[test]
    fn an_empty_retail_board_is_a_page() {
        let empty = r#"{"leaderboardEntries":[],"leaderboardSize":0,"isBackedUp":null}"#;
        assert!(is_page(&board(empty), false));
    }

    #[test]
    fn a_page_is_in_the_order_of_its_board() {
        let page = board(
            r#"{"leaderboardEntries":[
                {"value":5,"entityId":"a","matchId":null,"rank":1},
                {"value":2,"entityId":"b","matchId":null,"rank":2}
            ],"leaderboardSize":2,"isBackedUp":true}"#,
        );
        assert!(is_page(&page, false));
        assert!(!is_page(&page, true));
    }

    #[test]
    fn a_row_of_an_id_with_no_value_is_empty() {
        let rows = format!(
            r#"{{"leaderboardEntries":[{{"value":null,"entityId":"{NOBODY}","matchId":null,"rank":null}}]}}"#
        );
        assert!(is_empty_row(&board(&rows)));
    }
}
