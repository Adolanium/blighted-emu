// SPDX-License-Identifier: AGPL-3.0-or-later
//! The issue list of the Issues page: rows in the global database, written on the page or
//! imported from an outside list (`[issues]`, off by default) or one GitHub issue.

pub mod api;
pub mod github;

use std::time::Duration;

use nw_db::{IssueFields, IssueStatus};
use nw_login::install_crypto_provider;
use reqwest::Client;
use serde::Deserialize;

/// The schemes a link may have: the page makes each link clickable, so `javascript:` and the
/// like are refused.
const WEB_SCHEMES: [&str; 2] = ["https://", "http://"];
/// The longest wait for the outside list.
const IMPORT_TIMEOUT: Duration = Duration::from_secs(10);

/// Status words of outside lists, by the status they mean. A word not here is `new`.
const STATUS_WORDS: [(&str, IssueStatus); 12] = [
    ("new", IssueStatus::New),
    ("open", IssueStatus::New),
    ("commented", IssueStatus::Confirmed),
    ("confirmed", IssueStatus::Confirmed),
    ("reporter-confirmed", IssueStatus::Confirmed),
    ("fixing", IssueStatus::Fixing),
    ("in-progress", IssueStatus::Fixing),
    ("fixed", IssueStatus::Fixed),
    ("done", IssueStatus::Fixed),
    ("closed", IssueStatus::Fixed),
    ("not-a-bug", IssueStatus::WontFix),
    ("wont-fix", IssueStatus::WontFix),
];

/// True for an `http` or `https` address.
pub fn is_web_link(text: &str) -> bool {
    WEB_SCHEMES.iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            && text.len() > scheme.len()
    })
}

/// The status a word of an outside list means (case and `_`/space ignored).
pub fn status_of(word: &str) -> IssueStatus {
    let word = word.trim().to_lowercase().replace(['_', ' '], "-");
    STATUS_WORDS
        .iter()
        .find(|(known, _)| *known == word)
        .map_or(IssueStatus::New, |(_, status)| *status)
}

/// One row of an outside list.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OutsideIssue {
    /// Its id there: text or a number.
    pub id: serde_json::Value,
    /// One line.
    pub title: String,
    /// Its status word.
    #[serde(default)]
    pub status: String,
    /// Its web address.
    #[serde(default)]
    pub link: Option<String>,
}

impl OutsideIssue {
    /// The id as text; `None` for an id that is neither text nor a number, or is empty.
    pub fn source_id(&self) -> Option<String> {
        match &self.id {
            serde_json::Value::String(text) if !text.trim().is_empty() => {
                Some(text.trim().to_owned())
            }
            serde_json::Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }

    /// What the issue list keeps of it; `None` without a title. A link that is not a web
    /// address is left out.
    pub fn fields(&self) -> Option<IssueFields> {
        let title = self.title.trim();
        (!title.is_empty()).then(|| IssueFields {
            title: title.to_owned(),
            body: String::new(),
            status: status_of(&self.status),
            taken_by: None,
            links: self
                .link
                .iter()
                .map(|link| link.trim().to_owned())
                .filter(|link| is_web_link(link))
                .collect(),
        })
    }
}

/// Reads the outside list at `url`.
///
/// # Errors
///
/// Returns the reason when the list cannot be reached or is not a JSON list of issues.
pub async fn fetch_outside(url: &str) -> Result<Vec<OutsideIssue>, String> {
    install_crypto_provider();
    let client = Client::builder()
        .timeout(IMPORT_TIMEOUT)
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("the list answered {status}"));
    }
    response.json().await.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_web_addresses_are_links() {
        assert!(is_web_link("https://example.test/a"));
        assert!(is_web_link("HTTP://example.test"));
        assert!(!is_web_link("https://"));
        assert!(!is_web_link("javascript:alert(1)"));
        assert!(!is_web_link("ftp://example.test"));
    }

    #[test]
    fn outside_status_words_map_and_unknown_words_are_new() {
        assert_eq!(status_of("Not a bug"), IssueStatus::WontFix);
        assert_eq!(status_of("reporter_confirmed"), IssueStatus::Confirmed);
        assert_eq!(status_of("commented"), IssueStatus::Confirmed);
        assert_eq!(status_of("closed"), IssueStatus::Fixed);
        assert_eq!(status_of("something else"), IssueStatus::New);
    }

    #[test]
    fn an_outside_row_needs_a_title_and_keeps_only_web_links() {
        let row: OutsideIssue = serde_json::from_value(json!({
            "id": 7, "title": " doors stick ", "status": "fixed", "link": "javascript:x",
            "updated": "2026-12-19"
        }))
        .expect("row");
        assert_eq!(row.source_id().as_deref(), Some("7"));
        let fields = row.fields().expect("fields");
        assert_eq!(fields.title, "doors stick");
        assert_eq!(fields.status, IssueStatus::Fixed);
        assert!(fields.links.is_empty());
        let untitled: OutsideIssue =
            serde_json::from_value(json!({ "id": "a", "title": " " })).expect("row");
        assert_eq!(untitled.fields(), None);
        let no_id: OutsideIssue =
            serde_json::from_value(json!({ "id": null, "title": "t" })).expect("row");
        assert_eq!(no_id.source_id(), None);
    }
}
