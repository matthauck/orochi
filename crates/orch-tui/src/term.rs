//! The interactive runtime (terminal, input thread, effect executor) and the headless `--dump`.

use crate::api::{self, Connection, Env};
use crate::diff::find_in_path;
use crate::keymap::parse_key;
use crate::model::*;
use crate::ui;
use crate::update::{self, Effect, Msg};
use anyhow::Context;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{self, Event as CtEvent, KeyEventKind};
use ratatui::Terminal;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

fn opts_for(conn: &Connection) -> Opts {
    Opts {
        delta: find_in_path("delta").is_some(),
        web_base: conn.web_base.clone(),
    }
}

/// Run the interactive TUI until the user quits.
pub async fn run(conn: Connection) -> anyhow::Result<()> {
    let env = Env::new(conn);
    let mut model = Model::new(opts_for(&env.conn));
    let (tx, mut rx) = unbounded_channel::<Msg>();

    // Fail fast with a readable error if the daemon isn't there.
    if let Err(e) = env.client.call("GET", "/api/health", None).await {
        anyhow::bail!(
            "cannot reach the daemon at {}: {e:#}\nstart it with `orch daemon`",
            env.conn.base
        );
    }

    let paused = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    spawn_input(tx.clone(), paused.clone(), stop.clone());
    let tick_tx = tx.clone();
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(Duration::from_millis(100));
        loop {
            iv.tick().await;
            if tick_tx.send(Msg::Tick).is_err() {
                return;
            }
        }
    });
    api::spawn_events(env.clone(), tx.clone());
    spawn_fx(
        &env,
        &tx,
        Effect::Refresh {
            include_done: false,
            archived: false,
        },
    );

    let mut terminal = ratatui::init();
    let size = terminal.size()?;
    model.size = (size.width, size.height);
    let result = event_loop(&mut terminal, &mut model, &mut rx, &env, &tx, &paused).await;
    stop.store(true, Ordering::Relaxed);
    ratatui::restore();
    result
}

async fn event_loop(
    terminal: &mut ratatui::DefaultTerminal,
    model: &mut Model,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    env: &Arc<Env>,
    tx: &UnboundedSender<Msg>,
    paused: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    terminal.draw(|f| ui::draw(f, model))?;
    while let Some(first) = rx.recv().await {
        let mut msgs = vec![first];
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
        for msg in msgs {
            for fx in update::update(model, msg) {
                match fx {
                    Effect::Quit => return Ok(()),
                    Effect::OpenUrl(u) => match open_url(&u) {
                        Ok(()) => model.set_toast(format!("opened {u}"), false),
                        Err(e) => model.set_toast(format!("cannot open browser: {e}"), true),
                    },
                    Effect::OpenHelix(p) => {
                        let note = open_helix(terminal, paused, &p).await;
                        match note {
                            Ok(n) => model.set_toast(n, false),
                            Err(e) => model.set_toast(format!("helix: {e:#}"), true),
                        }
                        terminal.clear()?;
                    }
                    other => spawn_fx(env, tx, other),
                }
            }
        }
        terminal.draw(|f| ui::draw(f, model))?;
    }
    Ok(())
}

fn spawn_fx(env: &Arc<Env>, tx: &UnboundedSender<Msg>, fx: Effect) {
    let (env, tx) = (env.clone(), tx.clone());
    tokio::spawn(async move {
        for m in api::exec(&env, fx).await {
            let _ = tx.send(m);
        }
    });
}

fn spawn_input(tx: UnboundedSender<Msg>, paused: Arc<AtomicBool>, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            if paused.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(30));
                continue;
            }
            match event::poll(Duration::from_millis(40)) {
                Ok(true) => match event::read() {
                    Ok(CtEvent::Key(k)) if k.kind != KeyEventKind::Release => {
                        if tx.send(Msg::Key(k)).is_err() {
                            return;
                        }
                    }
                    Ok(CtEvent::Resize(w, h)) => {
                        let _ = tx.send(Msg::Resize(w, h));
                    }
                    Ok(_) => {}
                    Err(_) => return,
                },
                Ok(false) => {}
                Err(_) => return,
            }
        }
    });
}

/// Open a URL with the desktop opener.
pub fn open_url(url: &str) -> std::io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Open a slot dir / file in Helix: a new tmux window inside tmux, else suspend the TUI and run
/// `hx` in the foreground.
async fn open_helix(
    terminal: &mut ratatui::DefaultTerminal,
    paused: &Arc<AtomicBool>,
    path: &Path,
) -> anyhow::Result<String> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(Path::new("."))
    };
    let arg = if path.is_dir() { Path::new(".") } else { path };
    if find_in_path("hx").is_none() {
        anyhow::bail!("`hx` not found on PATH");
    }
    if std::env::var_os("TMUX").is_some() {
        let st = std::process::Command::new("tmux")
            .arg("new-window")
            .arg("-c")
            .arg(dir)
            .arg("hx")
            .arg(arg)
            .status()
            .context("running tmux")?;
        anyhow::ensure!(st.success(), "tmux new-window failed");
        return Ok("opened in a new tmux window".into());
    }
    paused.store(true, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(100)).await;
    ratatui::restore();
    let st = std::process::Command::new("hx")
        .arg(arg)
        .current_dir(dir)
        .status();
    *terminal = ratatui::init();
    paused.store(false, Ordering::Relaxed);
    st.context("running hx")?;
    Ok("back from helix".into())
}

// ---- headless ----

#[derive(Debug, Clone)]
pub struct DumpOpts {
    pub width: u16,
    pub height: u16,
    /// Start in this list view (`inbox`, `board`, `tree`, `tasks`, `drafts`, `rules`).
    pub view: Option<String>,
    /// Open this task (id, or a case-insensitive title substring).
    pub task: Option<String>,
    /// Space-separated key tokens (`j`, `space`, `enter`, `ctrl-c`, `text:hello`) fed in order.
    pub keys: Option<String>,
}

impl Default for DumpOpts {
    fn default() -> Self {
        Self {
            width: 120,
            height: 40,
            view: None,
            task: None,
            keys: None,
        }
    }
}

/// Connect, load state, optionally drive some keys, render ONE frame and return it as text.
pub async fn dump(conn: Connection, o: DumpOpts) -> anyhow::Result<String> {
    let env = Env::new(conn);
    let mut model = Model::new(opts_for(&env.conn));
    model.size = (o.width, o.height);
    let health = env
        .client
        .call("GET", "/api/health", None)
        .await
        .with_context(|| format!("cannot reach the daemon at {}", env.conn.base))?;
    model.server_version = health["version"].as_str().map(str::to_string);
    model.conn = Conn::Live;
    settle(
        &env,
        &mut model,
        vec![Effect::Refresh {
            include_done: false,
            archived: false,
        }],
    )
    .await;
    if !model.loaded {
        anyhow::bail!(
            "could not load state from the daemon: {}",
            model
                .toast
                .as_ref()
                .map_or("unknown error", |t| t.text.as_str())
        );
    }
    if let Some(v) = &o.view {
        let v = ListView::parse(v).with_context(|| {
            format!("unknown view {v:?} (inbox, board, tree, tasks, drafts, rules)")
        })?;
        model.list.view = v;
        model.clamp_cursor();
        if v == ListView::Rules {
            settle(&env, &mut model, vec![Effect::LoadRules]).await;
        }
    }
    if let Some(t) = &o.task {
        let needle = t.to_lowercase();
        let id = model
            .tasks
            .values()
            .find(|x| x.task.id.0 == *t || x.task.title.to_lowercase().contains(&needle))
            .map(|x| x.task.id.0.clone())
            .with_context(|| format!("no task matching {t:?}"))?;
        let mut fx = vec![];
        update::open_task(&mut model, &id, &mut fx);
        settle(&env, &mut model, fx).await;
    }
    for tok in o.keys.as_deref().unwrap_or("").split_whitespace() {
        let events: Vec<_> = match tok.strip_prefix("text:") {
            Some(text) => text
                .chars()
                .filter_map(|c| parse_key(&c.to_string()))
                .collect(),
            None => vec![parse_key(tok).with_context(|| format!("bad key token {tok:?}"))?],
        };
        for k in events {
            let fx = update::update(&mut model, Msg::Key(k));
            settle(&env, &mut model, fx).await;
        }
    }
    Ok(render_text(&model, o.width, o.height))
}

/// Run effects to completion, feeding results back through the reducer (no terminal effects).
async fn settle(env: &Env, model: &mut Model, mut fx: Vec<Effect>) {
    let mut rounds = 0;
    while !fx.is_empty() && rounds < 20 {
        rounds += 1;
        let mut next = vec![];
        for e in std::mem::take(&mut fx) {
            for msg in api::exec(env, e).await {
                next.extend(update::update(model, msg));
            }
        }
        fx = next;
    }
}

/// One frame of `model` as plain text.
pub fn render_text(model: &Model, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("TestBackend is infallible");
    let _ = terminal.draw(|f| ui::draw(f, model));
    ui::buffer_text(terminal.backend().buffer())
}
