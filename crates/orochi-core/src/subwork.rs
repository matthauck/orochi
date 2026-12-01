//! Sub-work inside a task's agent session: subagents (the `Task`/`Agent` tool) and background
//! tasks (`Bash` with `run_in_background`, monitors). Derived from harness events and served as
//! `TaskView.activity` (docs/api.md). Pure; the daemon keeps one [`SubWorkTracker`] per task.

use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubWorkKind {
    Subagent,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubWorkStatus {
    Running,
    Done,
    Failed,
    /// Killed / interrupted / the session ended before it finished.
    Stopped,
}

/// One subagent or background task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubWork {
    /// The `tool_use` id that started it (matches a `tool_use` transcript entry).
    pub id: String,
    /// Subagent description / background task description.
    pub label: String,
    /// Subagent type (`general-purpose`) or the background command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Started with `run_in_background` (survives the end of the turn).
    #[serde(default)]
    pub backgrounded: bool,
    pub status: SubWorkStatus,
    pub started_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    /// Subagents: tool calls made so far (when the harness reports it).
    #[serde(default)]
    pub tool_uses: u32,
    /// Subagents: the tool (or activity text) it is on right now, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_tool: Option<String>,
}

impl SubWork {
    pub fn is_running(&self) -> bool {
        self.status == SubWorkStatus::Running
    }
}

/// `TaskView.activity`: running sub-work plus a few recently finished.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SubWorkActivity {
    #[serde(default)]
    pub subagents: Vec<SubWork>,
    #[serde(default)]
    pub background: Vec<SubWork>,
}

impl SubWorkActivity {
    pub fn running_subagents(&self) -> usize {
        self.subagents.iter().filter(|s| s.is_running()).count()
    }
    pub fn running_background(&self) -> usize {
        self.background.iter().filter(|s| s.is_running()).count()
    }
    pub fn any_running(&self) -> bool {
        self.running_subagents() + self.running_background() > 0
    }

    /// `2 subagents · 1 background` for what is running now; `None` when nothing is.
    pub fn summary(&self) -> Option<String> {
        let (a, b) = (self.running_subagents(), self.running_background());
        let mut parts = Vec::new();
        if a > 0 {
            parts.push(format!("{a} subagent{}", if a == 1 { "" } else { "s" }));
        }
        if b > 0 {
            parts.push(format!("{b} background"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The entry for a `tool_use` id (subagent or background task).
    pub fn find(&self, id: &str) -> Option<&SubWork> {
        self.subagents
            .iter()
            .chain(self.background.iter())
            .find(|w| w.id == id)
    }
}

/// What a harness reports about sub-work.
#[derive(Debug, Clone, PartialEq)]
pub enum SubWorkEvent {
    Started {
        id: String,
        kind: SubWorkKind,
        label: String,
        detail: Option<String>,
        backgrounded: bool,
    },
    Progress {
        id: String,
        tool_uses: Option<u32>,
        current_tool: Option<String>,
    },
    Ended {
        id: String,
        status: SubWorkStatus,
    },
    /// The harness's own handle for the entry (claude's `task_id`), needed to stop it later.
    /// Internal: never on the wire.
    TaskRef {
        id: String,
        task_ref: String,
    },
    /// The file a background job's output is written to, as the harness named it (claude's
    /// launch ack). Internal: never on the wire; the daemon follows it while the job runs.
    OutputFile {
        id: String,
        path: std::path::PathBuf,
    },
}

/// Finished entries kept per kind (oldest dropped first).
const KEEP_FINISHED: usize = 5;

/// Serializable (persisted per task so a daemon restart can report what it killed) except
/// `task_refs`, which are meaningless once the process is gone.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct SubWorkTracker {
    #[serde(default)]
    subagents: Vec<SubWork>,
    #[serde(default)]
    background: Vec<SubWork>,
    /// Harness handle (claude `task_id`) by `tool_use` id; internal, for `stop_task`.
    #[serde(skip)]
    task_refs: std::collections::HashMap<String, String>,
    /// Output file of a background job by `tool_use` id (as the harness named it); internal,
    /// kept across restarts so a finished job's output stays readable while the file exists.
    #[serde(default)]
    output_files: std::collections::HashMap<String, std::path::PathBuf>,
    /// Anything was ever tracked in this session (used to recognise unprompted turns that
    /// follow a background-task notification).
    #[serde(default)]
    seen: bool,
}

impl SubWorkTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seen_any(&self) -> bool {
        self.seen
    }

    /// The harness handle of an entry, when it reported one.
    pub fn task_ref(&self, id: &str) -> Option<&str> {
        self.task_refs.get(id).map(String::as_str)
    }

    /// The output file of a tracked background job, when the harness named one.
    pub fn output_file(&self, id: &str) -> Option<&std::path::Path> {
        self.output_files.get(id).map(|p| p.as_path())
    }

    /// Is the entry for this `tool_use` id running?
    pub fn is_running(&self, id: &str) -> bool {
        self.subagents
            .iter()
            .chain(self.background.iter())
            .any(|w| w.id == id && w.is_running())
    }

    /// `(tool_use id, harness task handle)` of every running backgrounded entry that has a
    /// handle: what an interrupt stops.
    pub fn running_background_refs(&self) -> Vec<(String, String)> {
        self.subagents
            .iter()
            .chain(self.background.iter())
            .filter(|w| w.is_running() && w.backgrounded)
            .filter_map(|w| Some((w.id.clone(), self.task_refs.get(&w.id)?.clone())))
            .collect()
    }

    fn list_mut(&mut self, kind: SubWorkKind) -> &mut Vec<SubWork> {
        match kind {
            SubWorkKind::Subagent => &mut self.subagents,
            SubWorkKind::Background => &mut self.background,
        }
    }

    fn find_mut(&mut self, id: &str) -> Option<&mut SubWork> {
        self.subagents
            .iter_mut()
            .chain(self.background.iter_mut())
            .find(|w| w.id == id)
    }

    /// Apply an event; returns true when the visible state changed.
    pub fn apply(&mut self, ev: SubWorkEvent, at: Timestamp) -> bool {
        match ev {
            SubWorkEvent::Started {
                id,
                kind,
                label,
                detail,
                backgrounded,
            } => {
                if let Some(w) = self.find_mut(&id) {
                    // Duplicate start (e.g. tool_use then task_started): fill in what is new.
                    let mut changed = false;
                    if detail.is_some() && w.detail != detail {
                        w.detail = detail;
                        changed = true;
                    }
                    if backgrounded && !w.backgrounded {
                        w.backgrounded = true;
                        changed = true;
                    }
                    if !label.is_empty() && w.label != label {
                        w.label = label;
                        changed = true;
                    }
                    return changed;
                }
                self.seen = true;
                self.list_mut(kind).push(SubWork {
                    id,
                    label,
                    detail,
                    backgrounded,
                    status: SubWorkStatus::Running,
                    started_at: at,
                    ended_at: None,
                    tool_uses: 0,
                    current_tool: None,
                });
                true
            }
            SubWorkEvent::Progress {
                id,
                tool_uses,
                current_tool,
            } => {
                let Some(w) = self.find_mut(&id) else {
                    return false;
                };
                if !w.is_running() {
                    return false;
                }
                let mut changed = false;
                if let Some(n) = tool_uses {
                    changed |= w.tool_uses != n;
                    w.tool_uses = n;
                }
                if current_tool.is_some() && w.current_tool != current_tool {
                    w.current_tool = current_tool;
                    changed = true;
                }
                changed
            }
            SubWorkEvent::TaskRef { id, task_ref } => {
                self.task_refs.insert(id, task_ref);
                false
            }
            SubWorkEvent::OutputFile { id, path } => {
                if self.background.iter().any(|w| w.id == id) {
                    self.output_files.insert(id, path);
                }
                false
            }
            SubWorkEvent::Ended { id, status } => {
                let Some(w) = self.find_mut(&id) else {
                    return false;
                };
                if !w.is_running() {
                    return false;
                }
                w.status = status;
                w.ended_at = Some(at);
                w.current_tool = None;
                self.trim();
                true
            }
        }
    }

    /// The turn ended: foreground subagents are over even if no end event arrived
    /// (interrupt); background ones keep running.
    pub fn end_foreground(&mut self, at: Timestamp) -> bool {
        let mut changed = false;
        for w in self
            .subagents
            .iter_mut()
            .chain(self.background.iter_mut())
            .filter(|w| w.is_running() && !w.backgrounded)
        {
            w.status = SubWorkStatus::Stopped;
            w.ended_at = Some(at);
            w.current_tool = None;
            changed = true;
        }
        if changed {
            self.trim();
        }
        changed
    }

    /// The session process is gone: nothing is running any more.
    pub fn end_all(&mut self, at: Timestamp) -> bool {
        let mut changed = false;
        for w in self
            .subagents
            .iter_mut()
            .chain(self.background.iter_mut())
            .filter(|w| w.is_running())
        {
            w.status = SubWorkStatus::Stopped;
            w.ended_at = Some(at);
            w.current_tool = None;
            changed = true;
        }
        if changed {
            self.trim();
        }
        changed
    }

    /// A daemon restart killed the session process: mark every running entry `stopped` and
    /// return them (as stopped, with their kind) so the caller can tell the agent. Empty when
    /// none were running.
    pub fn stop_all_after_restart(&mut self, at: Timestamp) -> Vec<(SubWorkKind, SubWork)> {
        let mut stopped = Vec::new();
        for (kind, list) in [
            (SubWorkKind::Subagent, &mut self.subagents),
            (SubWorkKind::Background, &mut self.background),
        ] {
            for w in list.iter_mut().filter(|w| w.is_running()) {
                w.status = SubWorkStatus::Stopped;
                w.ended_at = Some(at);
                w.current_tool = None;
                stopped.push((kind, w.clone()));
            }
        }
        if !stopped.is_empty() {
            self.trim();
        }
        stopped
    }

    pub fn any_running(&self) -> bool {
        self.subagents
            .iter()
            .chain(self.background.iter())
            .any(SubWork::is_running)
    }

    /// A subagent (foreground or backgrounded) is still working.
    pub fn subagent_running(&self) -> bool {
        self.subagents.iter().any(SubWork::is_running)
    }

    fn trim(&mut self) {
        for list in [&mut self.subagents, &mut self.background] {
            let finished = list.iter().filter(|w| !w.is_running()).count();
            let mut drop = finished.saturating_sub(KEEP_FINISHED);
            list.retain(|w| {
                if drop > 0 && !w.is_running() {
                    drop -= 1;
                    self.task_refs.remove(&w.id);
                    self.output_files.remove(&w.id);
                    false
                } else {
                    true
                }
            });
        }
    }

    pub fn snapshot(&self) -> SubWorkActivity {
        SubWorkActivity {
            subagents: self.subagents.clone(),
            background: self.background.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::now;

    fn start(id: &str, kind: SubWorkKind, bg: bool) -> SubWorkEvent {
        SubWorkEvent::Started {
            id: id.into(),
            kind,
            label: format!("work {id}"),
            detail: None,
            backgrounded: bg,
        }
    }

    #[test]
    fn lifecycle_and_wire_shape() {
        let mut t = SubWorkTracker::new();
        assert!(t.apply(start("a", SubWorkKind::Subagent, false), now()));
        assert!(t.apply(start("b", SubWorkKind::Background, true), now()));
        assert!(t.apply(
            SubWorkEvent::Progress {
                id: "a".into(),
                tool_uses: Some(2),
                current_tool: Some("Read".into())
            },
            now()
        ));
        assert!(!t.apply(
            SubWorkEvent::Progress {
                id: "a".into(),
                tool_uses: Some(2),
                current_tool: Some("Read".into())
            },
            now()
        ));
        let s = t.snapshot();
        assert_eq!((s.running_subagents(), s.running_background()), (1, 1));
        assert_eq!(s.subagents[0].tool_uses, 2);
        assert!(t.apply(
            SubWorkEvent::Ended {
                id: "a".into(),
                status: SubWorkStatus::Done
            },
            now()
        ));
        // Ending twice is a no-op.
        assert!(!t.apply(
            SubWorkEvent::Ended {
                id: "a".into(),
                status: SubWorkStatus::Failed
            },
            now()
        ));
        let v = serde_json::to_value(t.snapshot()).unwrap();
        assert_eq!(v["subagents"][0]["status"], "done");
        assert!(v["subagents"][0]["ended_at"].is_string());
        assert_eq!(v["background"][0]["status"], "running");
        assert!(v["background"][0].get("ended_at").is_none());
    }

    #[test]
    fn turn_end_stops_only_foreground_and_finished_list_is_bounded() {
        let mut t = SubWorkTracker::new();
        t.apply(start("fg", SubWorkKind::Subagent, false), now());
        t.apply(start("bg", SubWorkKind::Subagent, true), now());
        assert!(t.end_foreground(now()));
        let s = t.snapshot();
        assert_eq!(s.subagents[0].status, SubWorkStatus::Stopped);
        assert_eq!(s.subagents[1].status, SubWorkStatus::Running);
        assert!(t.end_all(now()));
        assert!(!t.any_running());
        for i in 0..10 {
            let id = format!("x{i}");
            t.apply(start(&id, SubWorkKind::Background, true), now());
            t.apply(
                SubWorkEvent::Ended {
                    id,
                    status: SubWorkStatus::Done,
                },
                now(),
            );
        }
        assert_eq!(t.snapshot().background.len(), KEEP_FINISHED);
        assert_eq!(t.snapshot().background.last().unwrap().id, "x9");
    }

    #[test]
    fn task_refs_are_internal_and_only_running_background_ones_are_stoppable() {
        let mut t = SubWorkTracker::new();
        t.apply(start("fg", SubWorkKind::Subagent, false), now());
        t.apply(start("bg", SubWorkKind::Background, true), now());
        t.apply(start("bg2", SubWorkKind::Background, true), now());
        for id in ["fg", "bg", "bg2"] {
            assert!(!t.apply(
                SubWorkEvent::TaskRef {
                    id: id.into(),
                    task_ref: format!("t_{id}")
                },
                now()
            ));
        }
        assert_eq!(t.task_ref("bg"), Some("t_bg"));
        assert!(t.is_running("fg"));
        let mut refs = t.running_background_refs();
        refs.sort();
        assert_eq!(
            refs,
            vec![("bg".into(), "t_bg".into()), ("bg2".into(), "t_bg2".into())]
        );
        t.apply(
            SubWorkEvent::Ended {
                id: "bg".into(),
                status: SubWorkStatus::Stopped,
            },
            now(),
        );
        assert!(!t.is_running("bg"));
        assert_eq!(t.running_background_refs().len(), 1);
        assert!(!serde_json::to_string(&t.snapshot())
            .unwrap()
            .contains("t_bg"));
    }

    #[test]
    fn restart_stops_running_and_state_roundtrips() {
        let mut t = SubWorkTracker::new();
        t.apply(start("a", SubWorkKind::Subagent, true), now());
        t.apply(start("b", SubWorkKind::Background, true), now());
        t.apply(start("c", SubWorkKind::Background, true), now());
        t.apply(
            SubWorkEvent::Ended {
                id: "c".into(),
                status: SubWorkStatus::Done,
            },
            now(),
        );
        t.apply(
            SubWorkEvent::TaskRef {
                id: "a".into(),
                task_ref: "t_a".into(),
            },
            now(),
        );
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("t_a"));
        let mut t2: SubWorkTracker = serde_json::from_str(&json).unwrap();
        assert!(t2.seen_any());
        assert_eq!(t2.snapshot(), t.snapshot());
        assert!(t2.task_ref("a").is_none());
        let stopped = t2.stop_all_after_restart(now());
        let ids: Vec<_> = stopped.iter().map(|(_, w)| w.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(stopped[0].0, SubWorkKind::Subagent);
        assert_eq!(stopped[1].0, SubWorkKind::Background);
        assert!(stopped
            .iter()
            .all(|(_, w)| w.status == SubWorkStatus::Stopped && w.ended_at.is_some()));
        assert!(!t2.any_running());
        // c stays done; a second call finds nothing.
        assert_eq!(t2.snapshot().background[1].status, SubWorkStatus::Done);
        assert!(t2.stop_all_after_restart(now()).is_empty());
    }

    #[test]
    fn summary_text() {
        let mut t = SubWorkTracker::new();
        assert_eq!(t.snapshot().summary(), None);
        t.apply(start("a", SubWorkKind::Subagent, false), now());
        assert_eq!(t.snapshot().summary().as_deref(), Some("1 subagent"));
        t.apply(start("b", SubWorkKind::Subagent, false), now());
        t.apply(start("c", SubWorkKind::Background, true), now());
        assert_eq!(
            t.snapshot().summary().as_deref(),
            Some("2 subagents · 1 background")
        );
        assert!(t.snapshot().find("c").is_some());
    }

    #[test]
    fn duplicate_start_enriches() {
        let mut t = SubWorkTracker::new();
        t.apply(start("a", SubWorkKind::Background, false), now());
        assert!(t.apply(
            SubWorkEvent::Started {
                id: "a".into(),
                kind: SubWorkKind::Background,
                label: "work a".into(),
                detail: Some("sleep 20".into()),
                backgrounded: true
            },
            now()
        ));
        let s = t.snapshot();
        assert_eq!(s.background.len(), 1);
        assert_eq!(s.background[0].detail.as_deref(), Some("sleep 20"));
        assert!(s.background[0].backgrounded);
    }
}
