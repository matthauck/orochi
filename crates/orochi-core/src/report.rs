//! The task report (docs/report.md): review results, standing decisions and follow-ups an agent
//! records as it works, and the user's responses to them.

use crate::ids::{ReportItemId, TaskId};
use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// Longest title, in characters: a report is read at a glance.
pub const REPORT_TITLE_MAX: usize = 120;
/// Longest detail, in characters.
pub const REPORT_DETAIL_MAX: usize = 400;
/// Most refs an item carries.
pub const REPORT_REFS_MAX: usize = 5;
/// Longest user note on a response, in characters.
pub const REPORT_NOTE_MAX: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Review,
    Decision,
    FollowUp,
}

impl ReportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Review => "review",
            Self::Decision => "decision",
            Self::FollowUp => "follow_up",
        }
    }

    /// The statuses an item of this kind can have.
    pub fn statuses(self) -> &'static [ReportStatus] {
        use ReportStatus::*;
        match self {
            Self::Review => &[Fixed, Declined, Proposed, Assumed],
            Self::Decision => &[Settled, Proposed, Assumed, Superseded],
            Self::FollowUp => &[Open, Done, Dismissed],
        }
    }

    /// The responses the user can give an item of this kind (none for a follow-up: its status is
    /// the user's to set).
    pub fn choices(self) -> &'static [ReportChoice] {
        use ReportChoice::*;
        match self {
            Self::Review => &[Accept, Fix, Decline],
            Self::Decision => &[Accept, Change],
            Self::FollowUp => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    /// review: the finding was fixed.
    Fixed,
    /// review: the finding was declined (out of scope, wrong, not worth it).
    Declined,
    /// review / decision: not done. The agent leaves it alone and acts only on the user's answer.
    Proposed,
    /// review / decision: done on the agent's best guess; the user should check it. (Was `held`
    /// before migration 0037.)
    Assumed,
    /// decision: standing.
    Settled,
    /// decision: replaced by a later one (`superseded_by`).
    Superseded,
    /// follow_up: not done yet.
    Open,
    /// follow_up: done (or a task was started for it).
    Done,
    /// follow_up: not worth doing.
    Dismissed,
}

impl ReportStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Declined => "declined",
            Self::Proposed => "proposed",
            Self::Assumed => "assumed",
            Self::Settled => "settled",
            Self::Superseded => "superseded",
            Self::Open => "open",
            Self::Done => "done",
            Self::Dismissed => "dismissed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportSeverity {
    Important,
    Minor,
}

/// The user's answer to an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportChoice {
    /// Go with what the agent did.
    Accept,
    /// review: fix it.
    Fix,
    /// review: leave it.
    Decline,
    /// decision: change it as the note says.
    Change,
}

impl ReportChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Fix => "fix",
            Self::Decline => "decline",
            Self::Change => "change",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportResponse {
    pub choice: ReportChoice,
    #[serde(default)]
    pub note: Option<String>,
    /// When the user picked it.
    pub at: Timestamp,
    /// When it went to the agent; `None` while pending.
    #[serde(default)]
    pub sent_at: Option<Timestamp>,
}

/// Where a linked row in a parent's report comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportSource {
    pub task_id: TaskId,
    pub item_id: ReportItemId,
    /// The subtask's title when the item was shared.
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportItem {
    pub id: ReportItemId,
    pub task_id: TaskId,
    pub kind: ReportKind,
    pub status: ReportStatus,
    pub title: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub severity: Option<ReportSeverity>,
    #[serde(default)]
    pub refs: Vec<String>,
    #[serde(default)]
    pub superseded_by: Option<ReportItemId>,
    #[serde(default)]
    pub source: Option<ReportSource>,
    #[serde(default)]
    pub response: Option<ReportResponse>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl ReportItem {
    /// A response the user picked that has not gone to the agent yet.
    pub fn pending_response(&self) -> Option<&ReportResponse> {
        self.response.as_ref().filter(|r| r.sent_at.is_none())
    }
}

/// The message that sends the user's pending responses to the agent: one line per item, naming
/// it as `[r:<id>]` so the agent can update it. `items` are those with a pending response.
pub fn compose_responses(items: &[ReportItem]) -> String {
    let mut out = String::from("[report: responses from the user]\n");
    for it in items {
        let Some(r) = it.response.as_ref() else {
            continue;
        };
        let what = match (it.kind, r.choice) {
            (_, ReportChoice::Accept) if it.status == ReportStatus::Proposed => {
                "accept: go ahead as proposed".to_string()
            }
            (_, ReportChoice::Accept) => "accept".to_string(),
            (ReportKind::Review, ReportChoice::Fix) => "fix it".to_string(),
            (ReportKind::Review, ReportChoice::Decline) => "leave it (decline)".to_string(),
            (_, ReportChoice::Change) => "change it".to_string(),
            (_, c) => c.as_str().to_string(),
        };
        out.push_str(&format!(
            "\n- {} [r:{}] {:?} ({}): {what}",
            it.kind.as_str().replace('_', "-"),
            it.id,
            it.title,
            it.status.as_str()
        ));
        if let Some(note) = r.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            out.push_str(&format!(". {note}"));
        }
    }
    out.push_str(
        "\n\nAct on these, then update each item with the report tool (status, and a detail if it \
         helps).",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ReportKind, status: ReportStatus, title: &str) -> ReportItem {
        ReportItem {
            id: ReportItemId("I1".into()),
            task_id: TaskId("T".into()),
            kind,
            status,
            title: title.into(),
            detail: None,
            severity: None,
            refs: vec![],
            superseded_by: None,
            source: None,
            response: None,
            created_at: crate::now(),
            updated_at: crate::now(),
        }
    }

    #[test]
    fn every_kind_takes_its_own_statuses_only() {
        for k in [ReportKind::Review, ReportKind::Decision] {
            assert!(k.statuses().contains(&ReportStatus::Proposed));
            assert!(k.statuses().contains(&ReportStatus::Assumed));
        }
        assert!(!ReportKind::Review
            .statuses()
            .contains(&ReportStatus::Settled));
        assert!(!ReportKind::FollowUp
            .statuses()
            .contains(&ReportStatus::Proposed));
        assert!(!ReportKind::FollowUp
            .statuses()
            .contains(&ReportStatus::Assumed));
        assert!(ReportKind::FollowUp.choices().is_empty());
    }

    #[test]
    fn responses_compose_one_line_per_item() {
        let mut a = item(ReportKind::Review, ReportStatus::Fixed, "Rename foo");
        a.response = Some(ReportResponse {
            choice: ReportChoice::Decline,
            note: Some(" keep the old name ".into()),
            at: crate::now(),
            sent_at: None,
        });
        let mut b = item(ReportKind::Decision, ReportStatus::Assumed, "Use a table");
        b.id = ReportItemId("I2".into());
        b.response = Some(ReportResponse {
            choice: ReportChoice::Accept,
            note: None,
            at: crate::now(),
            sent_at: None,
        });
        let mut c = item(
            ReportKind::Review,
            ReportStatus::Proposed,
            "Split the module",
        );
        c.id = ReportItemId("I3".into());
        c.response = b.response.clone();
        let m = compose_responses(&[a, b, c]);
        assert!(m.starts_with("[report: responses from the user]\n"), "{m}");
        assert!(
            m.contains(
                "- review [r:I1] \"Rename foo\" (fixed): leave it (decline). keep the old name"
            ),
            "{m}"
        );
        assert!(
            m.contains("- decision [r:I2] \"Use a table\" (assumed): accept\n"),
            "{m}"
        );
        assert!(
            m.contains(
                "- review [r:I3] \"Split the module\" (proposed): accept: go ahead as proposed\n"
            ),
            "{m}"
        );
    }

    #[test]
    fn statuses_round_trip_as_snake_case() {
        for s in [ReportStatus::Proposed, ReportStatus::Assumed] {
            let v = serde_json::to_value(s).unwrap();
            assert_eq!(v, serde_json::Value::String(s.as_str().into()));
            assert_eq!(serde_json::from_value::<ReportStatus>(v).unwrap(), s);
        }
        assert!(serde_json::from_str::<ReportStatus>("\"held\"").is_err());
    }
}
