//! The interactive runtime (terminal, input thread, effect executor) and the headless `--dump`.

use crate::api::{self, Connection, Env};
use crate::diff::find_in_path;
use crate::keymap::parse_key;
use crate::model::*;
use crate::ui;
use crate::update::{self, Effect, Msg};
use anyhow::Context;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event as CtEvent, KeyEventKind, MouseEventKind,
};
use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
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
        desktop_notify: notify_pref_path().is_some_and(|p| p.exists()),
        profile: conn.profile.clone(),
        profiles: conn.profiles.clone(),
    }
}

/// Marker file persisting the `notify.desktop` toggle (present = on).
fn notify_pref_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))?;
    Some(base.join("orochi").join("tui-desktop-notify"))
}

fn save_notify_pref(on: bool) {
    let Some(p) = notify_pref_path() else { return };
    if on {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&p, "1\n");
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

/// OSC 9 desktop notification (iTerm2, Ghostty, WezTerm): `ESC ] 9 ; <title>: <body> BEL`, with
/// control characters (which could end or inject escape sequences) replaced by spaces.
pub fn osc9(title: &str, body: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let text = if body.trim().is_empty() {
        clean(title)
    } else {
        format!("{}: {}", clean(title), clean(body))
    };
    format!("\x1b]9;{text}\x07")
}

/// Interactive-run settings that come from flags / config rather than the daemon.
#[derive(Debug, Clone, Copy)]
pub struct RunOpts {
    pub theme: crate::theme::Pref,
    /// Capture the mouse (click to open, wheel to scroll). Costs native text selection, which
    /// still works with shift held in most terminals.
    pub mouse: bool,
    /// Exit with [`Exit::Reauth`] when the daemon rejects the session token (remote profiles),
    /// so the caller can mint a new session. Off: the error is only shown.
    pub reauth: bool,
}

/// Why the interactive TUI returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    Quit,
    /// The user asked to switch to this profile; the caller re-runs the TUI against it.
    Switch(String),
    /// The session token was rejected (HTTP 401); re-run against the same profile.
    Reauth,
}

impl Default for RunOpts {
    fn default() -> Self {
        Self {
            theme: crate::theme::Pref::Auto,
            mouse: true,
            reauth: false,
        }
    }
}

fn set_mouse(on: bool) {
    let mut out = std::io::stdout();
    let _ = if on {
        ratatui::crossterm::execute!(out, EnableMouseCapture)
    } else {
        ratatui::crossterm::execute!(out, DisableMouseCapture)
    };
}

/// Run the interactive TUI until the user quits, switches profile or (`opts.reauth`) the daemon
/// rejects the session token.
pub async fn run(conn: Connection, opts: RunOpts) -> anyhow::Result<Exit> {
    crate::theme::init(crate::theme::mode_from_env(opts.theme));
    let env = Env::new(conn);
    let mut model = Model::new(opts_for(&env.conn));
    let (tx, mut rx) = unbounded_channel::<Msg>();

    // Fail fast with a readable error if the daemon isn't there.
    if let Err(e) = env.client.call("GET", "/api/health", None).await {
        anyhow::bail!(
            "cannot reach the daemon at {}: {e:#}\nstart it with `orochi daemon`",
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
    if opts.mouse {
        set_mouse(true);
        // `ratatui::init` restores the screen on panic; the mouse mode needs the same care.
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            set_mouse(false);
            prev(info);
        }));
    }
    let size = terminal.size()?;
    model.size = (size.width, size.height);
    let result = event_loop(&mut terminal, &mut model, &mut rx, &env, &tx, &paused, opts).await;
    stop.store(true, Ordering::Relaxed);
    if opts.mouse {
        set_mouse(false);
    }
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
    opts: RunOpts,
) -> anyhow::Result<Exit> {
    draw_frame(terminal, model)?;
    let mut ticks: u64 = 0;
    while let Some(first) = rx.recv().await {
        let mut msgs = vec![first];
        while let Ok(m) = rx.try_recv() {
            msgs.push(m);
        }
        // A batch of nothing but ticks only needs a redraw when something moves by itself
        // (spinners, toasts) or once a second for the ages and elapsed counters.
        let only_ticks = msgs.iter().all(|m| matches!(m, Msg::Tick));
        ticks += msgs.iter().filter(|m| matches!(m, Msg::Tick)).count() as u64;
        for msg in msgs {
            if opts.reauth && matches!(msg, Msg::Unauthorized) {
                return Ok(Exit::Reauth);
            }
            for fx in update::update(model, msg) {
                match fx {
                    Effect::Quit => return Ok(Exit::Quit),
                    Effect::SwitchProfile(p) => return Ok(Exit::Switch(p)),
                    Effect::OpenUrl(u) => match open_url(&u) {
                        Ok(()) => model.set_toast(format!("opened {u}"), false),
                        Err(e) => model.set_toast(format!("cannot open browser: {e}"), true),
                    },
                    Effect::DesktopNotify { title, body } => {
                        use std::io::Write;
                        let mut out = std::io::stdout();
                        let _ = out.write_all(osc9(&title, &body).as_bytes());
                        let _ = out.flush();
                    }
                    Effect::SaveDesktopNotify(on) => save_notify_pref(on),
                    Effect::OpenHelix(p) => {
                        let note = open_helix(terminal, paused, &p, opts.mouse).await;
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
        if !only_ticks || ui::animating(model) || ticks % 10 == 0 {
            draw_frame(terminal, model)?;
        }
    }
    Ok(Exit::Quit)
}

/// Draw one frame inside a synchronized-update block (no tearing on terminals that support it).
fn draw_frame(terminal: &mut ratatui::DefaultTerminal, model: &Model) -> anyhow::Result<()> {
    let mut out = std::io::stdout();
    let _ = ratatui::crossterm::execute!(out, BeginSynchronizedUpdate);
    let r = terminal.draw(|f| ui::draw(f, model));
    let _ = ratatui::crossterm::execute!(out, EndSynchronizedUpdate);
    r?;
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
                    Ok(CtEvent::Mouse(me))
                        if matches!(
                            me.kind,
                            MouseEventKind::Down(_)
                                | MouseEventKind::ScrollUp
                                | MouseEventKind::ScrollDown
                        ) =>
                    {
                        if tx.send(Msg::Mouse(me)).is_err() {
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
    mouse: bool,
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
    if mouse {
        set_mouse(false);
    }
    ratatui::restore();
    let st = std::process::Command::new("hx")
        .arg(arg)
        .current_dir(dir)
        .status();
    *terminal = ratatui::init();
    if mouse {
        set_mouse(true);
    }
    paused.store(false, Ordering::Relaxed);
    st.context("running hx")?;
    Ok("back from helix".into())
}

// ---- headless ----

#[derive(Debug, Clone)]
pub struct DumpOpts {
    pub width: u16,
    pub height: u16,
    /// Start in this list view (`inbox`, `board`, `tree`, `tasks`, `rules`).
    pub view: Option<String>,
    /// Open this task (id, or a case-insensitive title substring).
    pub task: Option<String>,
    /// Space-separated key tokens (`j`, `space`, `enter`, `ctrl-c`, `text:hello`) fed in order.
    pub keys: Option<String>,
    /// Colour theme for the frame (`--theme`); the dump itself is plain text either way.
    pub theme: crate::theme::Pref,
}

impl Default for DumpOpts {
    fn default() -> Self {
        Self {
            width: 120,
            height: 40,
            view: None,
            task: None,
            keys: None,
            theme: crate::theme::Pref::Auto,
        }
    }
}

/// Connect, load state, optionally drive some keys, render ONE frame and return it as text.
pub async fn dump(conn: Connection, o: DumpOpts) -> anyhow::Result<String> {
    crate::theme::init(crate::theme::mode_from_env(o.theme));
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
        let v = ListView::parse(v)
            .with_context(|| format!("unknown view {v:?} (inbox, board, tree, tasks, rules)"))?;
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

#[cfg(test)]
mod osc9_tests {
    use super::osc9;

    #[test]
    fn osc9_strips_control_chars() {
        assert_eq!(osc9("T\x1b[31m", "a\nb\x07c"), "\x1b]9;T [31m: a b c\x07");
        assert_eq!(osc9("only", " "), "\x1b]9;only\x07");
    }
}
