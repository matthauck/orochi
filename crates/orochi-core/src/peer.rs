//! The name a task's Claude session goes by among the other Claude sessions on this machine.

use crate::ids::TaskId;

/// The name a task's Claude session is started with (`claude --name`): the one other Claude
/// sessions on this machine see in `ListAgents` and address with `SendMessage`.
/// `<repo>-<last 6 characters of the task id>`, lowercase, e.g. `orochi-k3v9qz`. It is fixed for
/// the task's whole life (a slot is often leased only after the session starts, and titles
/// change). Characters other than ASCII letters, digits, `.`, `_` and `-` become `-`.
pub fn peer_name(repo_name: &str, task_id: &TaskId) -> String {
    let id = task_id.as_str();
    let tail: String = id
        .chars()
        .skip(id.chars().count().saturating_sub(6))
        .collect();
    let repo = clean(repo_name);
    let repo = repo.trim_matches('-');
    let repo = if repo.is_empty() { "task" } else { repo };
    format!("{repo}-{}", clean(&tail))
}

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_and_id_tail() {
        let id = TaskId("01JABCDEFGHJKMNPQRSTVWXYZ0".into());
        assert_eq!(peer_name("orochi", &id), "orochi-vwxyz0");
        assert_eq!(peer_name("My Repo!", &id), "my-repo-vwxyz0");
        assert_eq!(peer_name("", &id), "task-vwxyz0");
        assert_eq!(peer_name("x", &TaskId("ab".into())), "x-ab");
    }
}
