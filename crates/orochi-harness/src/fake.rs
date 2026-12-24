//! A scripted [`Harness`] that spends no tokens: replays canned events per user message.
//!
//! ```no_run
//! # use orochi_harness::{fake::FakeHarness, *};
//! # async fn demo(spec: SessionSpec) -> Result<()> {
//! let fake = FakeHarness::from_jsonl(include_str!("../tests/fixtures/simple.jsonl"));
//! let mut s = fake.start(spec).await?;
//! s.send(UserMessage::text("hi")).await?;   // replays the fixture's first turn
//! # Ok(()) }
//! ```

use crate::claude::StreamParser;
use crate::types::*;
use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use orochi_core::Usage;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// One scripted turn: the events emitted in response to one `send` (should end in `TurnEnd`).
pub type FakeTurn = Vec<HarnessEvent>;

#[derive(Default)]
struct Shared {
    turns: Mutex<VecDeque<FakeTurn>>,
    sent: Mutex<Vec<String>>,
    sent_attachments: Mutex<Vec<Vec<Attachment>>>,
    interrupts: AtomicUsize,
    /// Task ids passed to `stop_task`.
    stops: Mutex<Vec<String>>,
    /// `stop_task` fails with `Unsupported` (an old CLI / tmux).
    stop_unsupported: std::sync::atomic::AtomicBool,
    /// Arguments of `background` calls (`None` = everything).
    backgrounds: Mutex<Vec<Option<String>>>,
    started: AtomicUsize,
    resumed: Mutex<Vec<String>>,
    specs: Mutex<Vec<SessionSpec>>,
    /// Event channels of opened sessions, so tests can end a turn that was scripted without
    /// a `TurnEnd` (see `end_turns`).
    live: Mutex<Vec<mpsc::WeakUnboundedSender<HarnessEvent>>>,
    /// While set, opened sessions keep their `Init` until `release_init` (see `hold_init`).
    hold_init: std::sync::atomic::AtomicBool,
    held: Mutex<Vec<(mpsc::WeakUnboundedSender<HarnessEvent>, HarnessEvent)>>,
    /// While set, `start` / `resume` wait (a slow spawn) until `release_spawns`.
    hold_spawns: std::sync::atomic::AtomicBool,
    spawn_gate: tokio::sync::Notify,
    /// Spawns waiting at the gate right now.
    spawns_waiting: AtomicUsize,
    /// This many coming `send`s fail as if the process had died (see `fail_sends`).
    fail_sends: AtomicUsize,
}

/// Scripted harness. Cloning shares state, so tests can keep a handle for assertions
/// (`sent()`, `interrupts()`) while the daemon owns another.
#[derive(Clone, Default)]
pub struct FakeHarness {
    shared: Arc<Shared>,
    caps: Arc<Mutex<Option<HarnessCapabilities>>>,
}

impl FakeHarness {
    /// Empty script: each `send` replies with a default text + `TurnEnd { end_turn }`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Script explicit turns. Sessions consume them in order across `send` calls (shared by all
    /// sessions of this harness); once exhausted the default reply is used.
    pub fn scripted(turns: Vec<FakeTurn>) -> Self {
        let h = Self::new();
        *h.shared.turns.lock().unwrap_or_else(|e| e.into_inner()) = turns.into();
        h
    }

    /// Queue more scripted turns behind those still waiting.
    pub fn script(&self, turns: Vec<FakeTurn>) {
        self.shared
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(turns);
    }

    /// Script from a captured stream-json transcript (see `tests/fixtures`): parsed with the real
    /// parser and split into turns at each `TurnEnd`.
    pub fn from_jsonl(jsonl: &str) -> Self {
        Self::scripted(turns_from_jsonl(jsonl))
    }

    /// Report these capabilities (default: the full Claude set). Shared by clones.
    pub fn with_capabilities(self, caps: HarnessCapabilities) -> Self {
        *self.caps.lock().unwrap_or_else(|e| e.into_inner()) = Some(caps);
        self
    }

    /// Texts passed to `send`, in order.
    pub fn sent(&self) -> Vec<String> {
        self.shared
            .sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attachments of each message passed to `send`, parallel to [`sent`](Self::sent).
    pub fn sent_attachments(&self) -> Vec<Vec<Attachment>> {
        self.shared
            .sent_attachments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn interrupts(&self) -> usize {
        self.shared.interrupts.load(Ordering::SeqCst)
    }

    /// Task ids passed to `stop_task`, in order.
    pub fn stopped_tasks(&self) -> Vec<String> {
        self.shared
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Arguments of `background` calls, in order (`None` = every foreground task).
    pub fn backgrounded(&self) -> Vec<Option<String>> {
        self.shared
            .backgrounds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Make `stop_task` fail like a harness that cannot stop tasks.
    pub fn set_stop_unsupported(&self, on: bool) {
        self.shared.stop_unsupported.store(on, Ordering::SeqCst);
    }

    /// Sessions opened from now on hold their `Init` (model, skills) until `release_init`, so a
    /// test can look at the state before the session reports, without racing it.
    pub fn hold_init(&self, on: bool) {
        self.shared.hold_init.store(on, Ordering::SeqCst);
    }

    /// Send the `Init` each held session kept back.
    pub fn release_init(&self) {
        let held = std::mem::take(&mut *self.shared.held.lock().unwrap_or_else(|e| e.into_inner()));
        for (weak, ev) in held {
            if let Some(tx) = weak.upgrade() {
                let _ = tx.send(ev);
            }
        }
    }

    /// While on, `start` and `resume` do not return until `release_spawns` (a slow spawn:
    /// claude starting, a login shell, a big checkout).
    pub fn hold_spawns(&self, on: bool) {
        self.shared.hold_spawns.store(on, Ordering::SeqCst);
        if !on {
            self.shared.spawn_gate.notify_waiters();
        }
    }

    /// Let held spawns go on (and stop holding new ones).
    pub fn release_spawns(&self) {
        self.hold_spawns(false);
    }

    /// Spawns waiting for `release_spawns` right now.
    pub fn spawns_waiting(&self) -> usize {
        self.shared.spawns_waiting.load(Ordering::SeqCst)
    }

    /// The next `n` `send`s, on any session, fail the way a write to a dead process does: the
    /// message is not taken, the call errors and the session exits.
    pub fn fail_sends(&self, n: usize) {
        self.shared.fail_sends.store(n, Ordering::SeqCst);
    }

    async fn spawn_gate(&self) {
        self.shared.spawns_waiting.fetch_add(1, Ordering::SeqCst);
        loop {
            let opened = self.shared.spawn_gate.notified();
            if !self.shared.hold_spawns.load(Ordering::SeqCst) {
                break;
            }
            opened.await;
        }
        self.shared.spawns_waiting.fetch_sub(1, Ordering::SeqCst);
    }

    /// Emit a normal `TurnEnd` on every opened session (for turns scripted without one).
    pub fn end_turns(&self) {
        for weak in self
            .shared
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            if let Some(tx) = weak.upgrade() {
                let _ = tx.send(HarnessEvent::TurnEnd {
                    stop_reason: "end_turn".into(),
                    usage: Usage::default(),
                });
            }
        }
    }

    /// Emit `ev` on every opened session, as if claude produced it unprompted.
    pub fn emit(&self, ev: HarnessEvent) {
        for weak in self
            .shared
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
        {
            if let Some(tx) = weak.upgrade() {
                let _ = tx.send(ev.clone());
            }
        }
    }

    pub fn started(&self) -> usize {
        self.shared.started.load(Ordering::SeqCst)
    }

    /// harness ids passed to `resume`.
    pub fn resumed(&self) -> Vec<String> {
        self.shared
            .resumed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Every `SessionSpec` passed to `start`/`resume`, in order.
    pub fn specs(&self) -> Vec<SessionSpec> {
        self.shared
            .specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn open(&self, spec: SessionSpec, harness_id: String) -> Box<dyn HarnessSession> {
        self.shared
            .specs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(spec.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        let init = HarnessEvent::Init {
            harness_id: harness_id.clone(),
            model: Some("fake".into()),
            tools: vec![],
            slash_commands: vec!["fake-skill".into(), "fake-cmd".into()],
            skills: vec!["fake-skill".into()],
        };
        if self.shared.hold_init.load(Ordering::SeqCst) {
            self.shared
                .held
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((tx.downgrade(), init));
        } else {
            let _ = tx.send(init);
        }
        self.shared
            .live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx.downgrade());
        let mut s = FakeSession {
            shared: self.shared.clone(),
            harness_id,
            tx: Some(tx),
            rx: Some(rx),
        };
        if let Some(p) = spec.initial_prompt {
            s.push_turn_with(&p, spec.initial_attachments);
        }
        Box::new(s)
    }
}

#[async_trait]
impl Harness for FakeHarness {
    fn capabilities(&self) -> HarnessCapabilities {
        self.caps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(HarnessCapabilities::claude)
    }

    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>> {
        self.spawn_gate().await;
        let n = self.shared.started.fetch_add(1, Ordering::SeqCst);
        Ok(self.open(spec, format!("fake-{n}")))
    }

    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>> {
        self.spawn_gate().await;
        self.shared
            .resumed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(harness_id.to_string());
        // A fork continues under a new id, like claude's `--fork-session`.
        let id = if spec.fork_session {
            let n = self.shared.started.fetch_add(1, Ordering::SeqCst);
            format!("fake-{n}")
        } else {
            harness_id.to_string()
        };
        Ok(self.open(spec, id))
    }
}

struct FakeSession {
    shared: Arc<Shared>,
    harness_id: String,
    tx: Option<mpsc::UnboundedSender<HarnessEvent>>,
    rx: Option<mpsc::UnboundedReceiver<HarnessEvent>>,
}

impl FakeSession {
    fn push_turn_with(&mut self, text: &str, attachments: Vec<Attachment>) {
        self.shared
            .sent_attachments
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(attachments);
        self.push_turn(text);
    }

    fn push_turn(&mut self, text: &str) {
        self.shared
            .sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(text.to_string());
        let turn = self
            .shared
            .turns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
            .unwrap_or_else(|| default_turn(text));
        if let Some(tx) = &self.tx {
            for ev in turn {
                // The scripted Init (from a fixture) would duplicate the one sent at open.
                if matches!(ev, HarnessEvent::Init { .. }) {
                    continue;
                }
                let _ = tx.send(ev);
            }
        }
    }
}

/// Message ids of default turns, unique per process.
static NEXT_UUID: AtomicUsize = AtomicUsize::new(1);

fn default_turn(text: &str) -> FakeTurn {
    vec![
        HarnessEvent::AssistantText {
            delta: format!("(fake) got: {text}"),
        },
        HarnessEvent::Checkpoint {
            uuid: format!("uuid-{}", NEXT_UUID.fetch_add(1, Ordering::SeqCst)),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]
}

#[async_trait]
impl HarnessSession for FakeSession {
    fn harness_id(&self) -> Option<&str> {
        Some(&self.harness_id)
    }

    async fn send(&mut self, msg: UserMessage) -> Result<()> {
        if self.tx.is_none() {
            return Err(HarnessError::NotRunning);
        }
        let fail = {
            let n = &self.shared.fail_sends;
            let mut cur = n.load(Ordering::SeqCst);
            loop {
                if cur == 0 {
                    break false;
                }
                match n.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(_) => break true,
                    Err(now) => cur = now,
                }
            }
        };
        if fail {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(HarnessEvent::Exited { code: Some(1) });
            }
            return Err(HarnessError::Io(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "fake: process gone",
            )));
        }
        self.push_turn_with(&msg.text, msg.attachments.clone());
        Ok(())
    }

    async fn interrupt(&mut self) -> Result<()> {
        self.shared.interrupts.fetch_add(1, Ordering::SeqCst);
        if let Some(tx) = &self.tx {
            let _ = tx.send(HarnessEvent::TurnEnd {
                stop_reason: "aborted_streaming".into(),
                usage: Usage::default(),
            });
        }
        Ok(())
    }

    async fn stop_task(&mut self, task_id: &str) -> Result<()> {
        if self.shared.stop_unsupported.load(Ordering::SeqCst) {
            return Err(HarnessError::Unsupported("fake: stop_task".into()));
        }
        self.shared
            .stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(task_id.to_string());
        Ok(())
    }

    async fn background(&mut self, tool_use_id: Option<&str>) -> Result<()> {
        self.shared
            .backgrounds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tool_use_id.map(str::to_string));
        Ok(())
    }

    fn events(&mut self) -> BoxStream<'static, HarnessEvent> {
        match self.rx.take() {
            Some(rx) => {
                futures::stream::unfold(
                    rx,
                    |mut rx| async move { rx.recv().await.map(|e| (e, rx)) },
                )
                .boxed()
            }
            None => futures::stream::empty().boxed(),
        }
    }

    async fn shutdown(&mut self) -> Result<()> {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(HarnessEvent::Exited { code: Some(0) });
        }
        Ok(())
    }
}

/// Parse a captured transcript and split it into turns (each ending at a `TurnEnd`).
pub fn turns_from_jsonl(jsonl: &str) -> Vec<FakeTurn> {
    let mut parser = StreamParser::new(true);
    let mut turns = Vec::new();
    let mut cur = Vec::new();
    for line in jsonl.lines() {
        for ev in parser.parse_line(line) {
            let end = matches!(ev, HarnessEvent::TurnEnd { .. });
            cur.push(ev);
            if end {
                turns.push(std::mem::take(&mut cur));
            }
        }
    }
    if !cur.is_empty() {
        turns.push(cur);
    }
    turns
}
