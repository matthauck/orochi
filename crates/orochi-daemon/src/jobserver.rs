//! The jobserver broker (`docs/build-resources.md`, part 2).
//!
//! cargo (and the rustc it runs), make 4.4+ and ninja 1.13+ take a token from a GNU make
//! jobserver before each job and give it back when it ends. Every task gets its own named pipe,
//! `<data_dir>/jobserver/<task>.fifo`, advertised as `MAKEFLAGS=--jobserver-auth=fifo:<path>`,
//! and the daemon moves tokens between those pipes from one global budget:
//!
//! - each pipe keeps one free token (its reserve), outside the budget, so a build that starts
//!   is never stuck waiting for the broker to notice it;
//! - a pipe its clients drained is hungry: it gets tokens from the budget, up to an even share
//!   among the busy tasks, and more when nobody else wants them (work-conserving);
//! - tokens left sitting in a pipe are read back to the reserve, and when the budget is spent
//!   while a task is below its share, tokens are read back from tasks above theirs;
//! - a client killed mid-build never returns its tokens. When a task's tokens are out, its
//!   pipe has been quiet for a moment and no process has it open, they are written off; and
//!   the pipe goes away with its task.
//!
//! The pipe holds the tokens, so the daemon only counts: it sees how many are free (`FIONREAD`)
//! and knows how many it put in, and the difference is held by clients.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orochi_core::TaskId;

use crate::state::{lock, AppState};

/// How often the broker looks at the pipes.
const TICK: Duration = Duration::from_millis(20);
/// Free tokens beyond the reserve that sat this long without a taker are read back.
const IDLE: Duration = Duration::from_millis(100);
/// Held tokens with no pipe activity this long are checked for a dead holder: soon, so that
/// a build the agent killed is written off before it starts the next one (which opens the
/// pipe again, after which its tokens cannot be told apart).
const AUDIT_AFTER: Duration = Duration::from_secs(2);
/// While the pipe stays open (a long link step), checks back off up to this.
const AUDIT_MAX_BACKOFF: Duration = Duration::from_secs(16);

/// A jobserver pipe: what the broker needs of it (a fake in tests).
pub(crate) trait Pipe {
    /// Tokens in the pipe now.
    fn free(&self) -> io::Result<u32>;
    /// Write `n` tokens; returns how many were written.
    fn put(&self, n: u32) -> io::Result<u32>;
    /// Read up to `n` tokens without blocking; returns how many were read.
    fn take(&self, n: u32) -> io::Result<u32>;
}

struct Lease<P> {
    pipe: P,
    /// Tokens put into the pipe and not read back: free in the pipe or held by clients.
    granted: u32,
    /// Free tokens after the last tick.
    last: u32,
    /// When a client last took or returned a token (or the broker granted some).
    changed: Instant,
    /// When to check next for a dead holder, while tokens are held and the pipe is quiet.
    audit_at: Instant,
    audit_backoff: Duration,
}

impl<P> Lease<P> {
    /// Tokens beyond the reserve: what this lease draws from the budget.
    fn extras(&self) -> u32 {
        self.granted.saturating_sub(1)
    }
}

/// The token accounting, apart from timers and files so it can be tested.
pub(crate) struct Broker<P> {
    leases: HashMap<String, Lease<P>>,
    /// Tokens beyond the reserves, shared by all tasks.
    budget: u32,
}

impl<P: Pipe> Broker<P> {
    pub(crate) fn new(budget: u32) -> Self {
        Self {
            leases: HashMap::new(),
            budget,
        }
    }

    /// The budget for `tokens` jobs at once: a lone build gets its implicit job, the reserve
    /// and the budget, `tokens` in all.
    pub(crate) fn budget_for(tokens: u32) -> u32 {
        tokens.saturating_sub(2)
    }

    pub(crate) fn set_budget(&mut self, budget: u32) {
        self.budget = budget;
    }

    pub(crate) fn contains(&self, key: &str) -> bool {
        self.leases.contains_key(key)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.leases.is_empty()
    }

    /// Start brokering `pipe` for `key`. Tokens already in it (left from before a restart)
    /// count as granted.
    pub(crate) fn add(&mut self, key: &str, pipe: P, now: Instant) {
        let free = pipe.free().unwrap_or(0);
        self.leases.insert(
            key.to_string(),
            Lease {
                pipe,
                granted: free,
                last: free,
                changed: now,
                audit_at: now,
                audit_backoff: AUDIT_AFTER,
            },
        );
    }

    pub(crate) fn remove(&mut self, key: &str) -> Option<P> {
        self.leases.remove(key).map(|l| l.pipe)
    }

    fn spare(&self) -> u32 {
        let used: u32 = self.leases.values().map(Lease::extras).sum();
        self.budget.saturating_sub(used)
    }

    /// One pass: see what clients took or returned, read back idle and over-share tokens,
    /// then hand out the spare. Returns the leases due a check for a dead holder.
    pub(crate) fn tick(&mut self, now: Instant) -> Vec<String> {
        // What changed since the last tick. An empty pipe is hungry: its clients drained it
        // (or a reclaim did, and they hold what they need).
        let mut free: HashMap<String, u32> = HashMap::new();
        for (key, l) in self.leases.iter_mut() {
            let n = match l.pipe.free() {
                Ok(n) => n,
                Err(e) => {
                    tracing::debug!(task = %key, error = %e, "jobserver: reading the pipe");
                    continue;
                }
            };
            // More than we put in: clients returned tokens granted before a restart.
            l.granted = l.granted.max(n);
            if n != l.last {
                l.changed = now;
            }
            if l.granted == n {
                // Nothing held: the next hold starts with a quick check again.
                l.audit_backoff = AUDIT_AFTER;
            }
            l.last = n;
            free.insert(key.clone(), n);
        }
        let empty: std::collections::HashSet<String> = free
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(k, _)| k.clone())
            .collect();
        let hungry = |key: &str| empty.contains(key);
        let busy = self
            .leases
            .iter()
            .filter(|(k, l)| hungry(k) || l.extras() > 0)
            .count()
            .max(1) as u32;
        let share = self.budget / busy;

        // Idle tokens back to the reserve.
        for (key, l) in self.leases.iter_mut() {
            let n = free.get(key).copied().unwrap_or(0);
            if n > 1 && now.duration_since(l.changed) >= IDLE {
                let got = l.pipe.take(n - 1).unwrap_or(0);
                l.granted -= got.min(l.granted);
                l.last = n - got;
                free.insert(key.clone(), l.last);
            }
        }
        // Over-share tokens back to the budget, while a hungry lease is below its share and
        // nothing is spare. Only what sits free in the pipe can be read back; clients hand
        // the rest in as their jobs end.
        let starved = self
            .leases
            .iter()
            .any(|(k, l)| hungry(k) && l.extras() < share);
        if starved && self.spare() == 0 {
            for (key, l) in self.leases.iter_mut() {
                let n = free.get(key).copied().unwrap_or(0);
                let over = l.extras().saturating_sub(share);
                if over > 0 && n > 0 {
                    let got = l.pipe.take(over.min(n)).unwrap_or(0);
                    l.granted -= got.min(l.granted);
                    l.last = n - got;
                }
            }
        }

        // Hand out: a reserve to every empty lease with nothing out, then the spare to the
        // hungry ones, least served first: up to the share, then whatever is left.
        let mut order: Vec<String> = self.leases.keys().filter(|k| hungry(k)).cloned().collect();
        order.sort_by_key(|k| self.leases.get(k).map(Lease::extras).unwrap_or(0));
        for key in &order {
            if let Some(l) = self.leases.get_mut(key) {
                if l.granted == 0 {
                    Self::grant(l, 1, now);
                }
            }
        }
        for pass in 0..2 {
            for key in &order {
                let spare = self.spare();
                if spare == 0 {
                    break;
                }
                let Some(l) = self.leases.get_mut(key) else {
                    continue;
                };
                let want = if pass == 0 {
                    share.saturating_sub(l.extras())
                } else {
                    spare.div_ceil(order.len() as u32)
                };
                Self::grant(l, want.min(spare), now);
            }
        }

        // Held tokens on a quiet pipe: maybe their holder died.
        self.leases
            .iter()
            .filter(|(_, l)| {
                l.granted > l.last
                    && now.duration_since(l.changed) >= AUDIT_AFTER
                    && now >= l.audit_at
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn grant(l: &mut Lease<P>, n: u32, now: Instant) {
        if n == 0 {
            return;
        }
        let put = l.pipe.put(n).unwrap_or(0);
        l.granted += put;
        l.last += put;
        l.changed = now;
    }

    /// The pipe of a due audit, to look for its openers.
    pub(crate) fn audit_target(&self, key: &str) -> Option<&P> {
        self.leases.get(key).map(|l| &l.pipe)
    }

    /// After an audit: write off the held tokens if nobody has the pipe open, else look
    /// again later.
    pub(crate) fn audited(&mut self, key: &str, in_use: bool, now: Instant) {
        let Some(l) = self.leases.get_mut(key) else {
            return;
        };
        if in_use {
            l.audit_backoff = (l.audit_backoff * 2).min(AUDIT_MAX_BACKOFF);
            l.audit_at = now + l.audit_backoff;
            return;
        }
        let n = l.pipe.free().unwrap_or(l.last);
        if l.granted > n {
            tracing::info!(task = %key, tokens = l.granted - n, "jobserver: tokens of an ended build written off");
        }
        l.granted = n;
        l.last = n;
        l.audit_backoff = AUDIT_AFTER;
        l.audit_at = now;
    }

    /// (free in pipes, held by clients) over all leases, for logs and tests.
    #[cfg(test)]
    fn totals(&self) -> (u32, u32) {
        self.leases.values().fold((0, 0), |(f, h), l| {
            let n = l.pipe.free().unwrap_or(0);
            (f + n, h + l.granted.saturating_sub(n))
        })
    }
}

/// A named pipe the daemon keeps open at both ends, so clients never see end-of-file and the
/// daemon can both add and read back tokens. Two descriptors, since macOS reports the bytes in a
/// fifo (`FIONREAD`) only through a read-only one.
pub(crate) struct Fifo {
    path: PathBuf,
    rd: std::fs::File,
    wr: std::fs::File,
}

impl Fifo {
    /// Open the fifo at `path`, making it (mode 0600) if needed; one left from an earlier
    /// daemon is reused, since running clients may still hold its path.
    fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_fifo() => {}
            Ok(_) => {
                std::fs::remove_file(path)?;
                Self::mkfifo(path.as_os_str().as_bytes())?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                Self::mkfifo(path.as_os_str().as_bytes())?;
            }
            Err(e) => return Err(e),
        }
        let flags = libc::O_NONBLOCK | libc::O_CLOEXEC;
        // The read end first: opening the write end without a reader fails with ENXIO.
        let rd = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(flags)
            .open(path)?;
        let wr = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(flags)
            .open(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            rd,
            wr,
        })
    }

    fn mkfifo(path: &[u8]) -> io::Result<()> {
        let c = std::ffi::CString::new(path)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
        // SAFETY: `c` is a valid NUL-terminated path.
        if unsafe { libc::mkfifo(c.as_ptr(), 0o600) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Pipe for Fifo {
    fn free(&self) -> io::Result<u32> {
        use std::os::fd::AsRawFd;
        let mut n: libc::c_int = 0;
        // SAFETY: FIONREAD writes one c_int through the pointer.
        if unsafe { libc::ioctl(self.rd.as_raw_fd(), libc::FIONREAD, &mut n) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(n.max(0) as u32)
    }

    fn put(&self, n: u32) -> io::Result<u32> {
        use std::io::Write;
        let buf = vec![b'+'; n as usize];
        match (&self.wr).write(&buf) {
            Ok(w) => Ok(w as u32),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(e),
        }
    }

    fn take(&self, n: u32) -> io::Result<u32> {
        use std::io::Read;
        let mut buf = vec![0u8; n as usize];
        match (&self.rd).read(&mut buf) {
            Ok(r) => Ok(r as u32),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(e),
        }
    }
}

/// Whether a process other than this one has `path` open.
fn opened_by_others(path: &Path) -> bool {
    let me = std::process::id();
    #[cfg(target_os = "linux")]
    {
        let Ok(target) = std::fs::canonicalize(path) else {
            return true;
        };
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return true;
        };
        for p in procs.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if pid == me {
                continue;
            }
            let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if std::fs::read_link(fd.path()).is_ok_and(|l| l == target) {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        // `lsof -t` lists the pids with the file open, one per line; exit 1 means none.
        let out = std::process::Command::new("lsof")
            .arg("-t")
            .arg("--")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.trim().parse::<u32>().ok())
                .any(|pid| pid != me),
            // No lsof: never write tokens off.
            Err(_) => true,
        }
    }
}

/// The broker's state in [`AppState`].
#[derive(Default)]
pub(crate) struct JobserverState {
    broker: Mutex<Option<Broker<Fifo>>>,
    running: AtomicBool,
}

/// `MAKEFLAGS` for a pipe at `fifo`, keeping the user's other flags. No `-j`: the make 3.81
/// macOS ships does not know the jobserver and would read a bare `-j` as unlimited.
fn makeflags(existing: Option<&str>, fifo: &Path) -> String {
    let auth = format!("--jobserver-auth=fifo:{}", fifo.display());
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(e) => format!("{e} {auth}"),
        None => auth,
    }
}

/// Whether the user's own `MAKEFLAGS` already sets parallelism, which then wins.
fn sets_own_jobs(flags: &str) -> bool {
    flags.split_whitespace().any(|w| {
        w.starts_with("--jobserver")
            || w.starts_with("--jobs")
            || (w.starts_with('-') && !w.starts_with("--") && w.contains('j'))
    })
}

fn fifo_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("jobserver")
}

impl AppState {
    /// `MAKEFLAGS` and `CARGO_MAKEFLAGS` naming `task`'s pipe, made on first use. Empty when
    /// `[jobserver]` is off, the repo opts out or the user's own `MAKEFLAGS` sets the jobs.
    pub(crate) fn jobserver_env(
        self: &Arc<Self>,
        task: &TaskId,
        repo: Option<&orochi_core::Repo>,
        base: Option<&[(String, String)]>,
    ) -> Vec<(String, String)> {
        let cfg = self.config().jobserver.clone();
        if !cfg.enabled {
            return Vec::new();
        }
        if let Some(repo) = repo {
            let on = orochi_git::RepoConfig::load(&repo.root_path)
                .map(|c| c.jobserver.enabled)
                .unwrap_or(true);
            if !on {
                return Vec::new();
            }
        }
        let existing = match base {
            Some(vars) => vars
                .iter()
                .find(|(k, _)| k == "MAKEFLAGS")
                .map(|(_, v)| v.clone()),
            None => std::env::var("MAKEFLAGS").ok(),
        };
        if existing.as_deref().is_some_and(sets_own_jobs) {
            return Vec::new();
        }
        let dir = fifo_dir(&self.info.data_dir);
        let path = dir.join(format!("{}.fifo", task.as_str()));
        {
            let mut guard = lock(&self.jobserver.broker);
            let broker = guard.get_or_insert_with(|| {
                Broker::new(Broker::<Fifo>::budget_for(cfg.effective_tokens()))
            });
            if !broker.contains(task.as_str()) {
                let opened = std::fs::create_dir_all(&dir)
                    .and_then(|_| {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                    })
                    .and_then(|_| Fifo::open(&path));
                match opened {
                    Ok(f) => broker.add(task.as_str(), f, Instant::now()),
                    Err(e) => {
                        tracing::warn!(error = %e, path = %path.display(), "jobserver: making the pipe failed");
                        return Vec::new();
                    }
                }
            }
        }
        self.start_jobserver();
        let flags = makeflags(existing.as_deref(), &path);
        vec![
            ("MAKEFLAGS".into(), flags.clone()),
            ("CARGO_MAKEFLAGS".into(), flags),
        ]
    }

    /// Run the broker loop, once. It stops when no pipe is left.
    fn start_jobserver(self: &Arc<Self>) {
        if self.jobserver.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let mut every = tokio::time::interval(TICK);
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let auditing = Arc::new(Mutex::new(std::collections::HashSet::<String>::new()));
            loop {
                every.tick().await;
                let now = Instant::now();
                let due = {
                    let mut guard = lock(&me.jobserver.broker);
                    let Some(broker) = guard.as_mut() else {
                        break;
                    };
                    if broker.is_empty() {
                        break;
                    }
                    let due = broker.tick(now);
                    due.into_iter()
                        .filter_map(|k| broker.audit_target(&k).map(|f| (k, f.path.clone())))
                        .collect::<Vec<_>>()
                };
                for (key, path) in due {
                    if !lock(&auditing).insert(key.clone()) {
                        continue;
                    }
                    let me = me.clone();
                    let auditing = auditing.clone();
                    tokio::spawn(async move {
                        let in_use = tokio::task::spawn_blocking(move || opened_by_others(&path))
                            .await
                            .unwrap_or(true);
                        if let Some(b) = lock(&me.jobserver.broker).as_mut() {
                            b.audited(&key, in_use, Instant::now());
                        }
                        lock(&auditing).remove(&key);
                    });
                }
            }
            me.jobserver.running.store(false, Ordering::SeqCst);
            // A pipe added between the last tick and the flag going down.
            let again = lock(&me.jobserver.broker)
                .as_ref()
                .is_some_and(|b| !b.is_empty());
            if again {
                me.start_jobserver();
            }
        });
    }

    /// Drop `task`'s pipe (archived or deleted): its tokens, held or not, return to the budget.
    pub(crate) fn close_jobserver(&self, task: &TaskId) {
        let fifo = lock(&self.jobserver.broker)
            .as_mut()
            .and_then(|b| b.remove(task.as_str()));
        if let Some(f) = fifo {
            let _ = std::fs::remove_file(&f.path);
        }
    }

    /// `[jobserver] tokens` changed.
    pub(crate) fn jobserver_config_changed(&self) {
        let tokens = self.config().jobserver.effective_tokens();
        if let Some(b) = lock(&self.jobserver.broker).as_mut() {
            b.set_budget(Broker::<Fifo>::budget_for(tokens));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A pipe whose tokens the test takes and returns by hand.
    #[derive(Clone, Default)]
    struct FakePipe(Rc<Cell<u32>>);

    impl FakePipe {
        /// A client takes up to `n` tokens; returns how many it got.
        fn client_take(&self, n: u32) -> u32 {
            let got = n.min(self.0.get());
            self.0.set(self.0.get() - got);
            got
        }
        fn client_return(&self, n: u32) {
            self.0.set(self.0.get() + n);
        }
    }

    impl Pipe for FakePipe {
        fn free(&self) -> io::Result<u32> {
            Ok(self.0.get())
        }
        fn put(&self, n: u32) -> io::Result<u32> {
            self.0.set(self.0.get() + n);
            Ok(n)
        }
        fn take(&self, n: u32) -> io::Result<u32> {
            Ok(self.client_take(n))
        }
    }

    fn broker(budget: u32, keys: &[&str]) -> (Broker<FakePipe>, Vec<FakePipe>, Instant) {
        let now = Instant::now();
        let mut b = Broker::new(budget);
        let pipes: Vec<FakePipe> = keys.iter().map(|_| FakePipe::default()).collect();
        for (k, p) in keys.iter().zip(&pipes) {
            b.add(k, p.clone(), now);
        }
        (b, pipes, now)
    }

    /// A build that keeps taking every token it sees, for `ticks` ticks.
    fn greedy(
        b: &mut Broker<FakePipe>,
        pipes: &[&FakePipe],
        now: &mut Instant,
        ticks: u32,
    ) -> Vec<u32> {
        let mut held = vec![0; pipes.len()];
        for _ in 0..ticks {
            *now += TICK;
            b.tick(*now);
            for (i, p) in pipes.iter().enumerate() {
                held[i] += p.client_take(u32::MAX);
            }
        }
        held
    }

    #[test]
    fn a_lone_build_gets_the_whole_budget() {
        let (mut b, pipes, mut now) = broker(8, &["a", "idle"]);
        let held = greedy(&mut b, &[&pipes[0]], &mut now, 10);
        // The reserve and the whole budget; the idle task keeps only its reserve.
        assert_eq!(held[0], 9);
        assert_eq!(pipes[1].free().unwrap(), 1);
    }

    #[test]
    fn busy_builds_split_the_budget() {
        let (mut b, pipes, mut now) = broker(8, &["a", "b"]);
        let held = greedy(&mut b, &[&pipes[0], &pipes[1]], &mut now, 5);
        assert_eq!(held, vec![5, 5]);
        assert_eq!(b.totals(), (0, 10));
    }

    #[test]
    fn a_late_build_wins_back_its_share_as_jobs_end() {
        let (mut b, pipes, mut now) = broker(8, &["a", "b"]);
        let mut a_held = greedy(&mut b, &[&pipes[0]], &mut now, 10)[0];
        assert_eq!(a_held, 9);
        // b starts: it takes its reserve, then a's jobs end one by one.
        let mut b_held = pipes[1].client_take(u32::MAX);
        for _ in 0..20 {
            if a_held > 0 {
                pipes[0].client_return(1);
                a_held -= 1;
            }
            now += TICK;
            b.tick(now);
            a_held += pipes[0].client_take(u32::MAX);
            b_held += pipes[1].client_take(u32::MAX);
        }
        assert_eq!((a_held, b_held), (5, 5));
    }

    #[test]
    fn idle_tokens_go_back_to_the_reserve() {
        let (mut b, pipes, mut now) = broker(8, &["a"]);
        let held = greedy(&mut b, &[&pipes[0]], &mut now, 3)[0];
        pipes[0].client_return(held);
        now += TICK;
        b.tick(now);
        now += IDLE;
        b.tick(now);
        assert_eq!(pipes[0].free().unwrap(), 1);
        assert_eq!(b.spare(), 8);
    }

    #[test]
    fn tokens_of_a_dead_build_are_written_off() {
        let (mut b, pipes, mut now) = broker(8, &["a"]);
        greedy(&mut b, &[&pipes[0]], &mut now, 3);
        assert_eq!(b.spare(), 0);
        // The build is killed holding everything; the pipe goes quiet.
        now += AUDIT_AFTER;
        let due = b.tick(now);
        assert_eq!(due, vec!["a".to_string()]);
        // Still open somewhere: look again later, not on the next tick.
        b.audited("a", true, now);
        assert!(b.tick(now + TICK).is_empty());
        b.audited("a", false, now);
        // The empty pipe is refilled, and what nobody takes goes back to the reserve.
        now += TICK;
        b.tick(now);
        now += IDLE;
        b.tick(now);
        assert_eq!(b.spare(), 8);
        assert_eq!(pipes[0].free().unwrap(), 1);
    }

    #[test]
    fn removing_a_task_frees_its_tokens() {
        let (mut b, pipes, mut now) = broker(8, &["a", "b"]);
        greedy(&mut b, &[&pipes[0]], &mut now, 10);
        assert_eq!(b.spare(), 0);
        b.remove("a");
        assert_eq!(b.spare(), 8);
    }

    #[test]
    fn budget_leaves_room_for_the_implicit_job_and_reserve() {
        assert_eq!(Broker::<FakePipe>::budget_for(10), 8);
        assert_eq!(Broker::<FakePipe>::budget_for(1), 0);
    }

    #[test]
    fn makeflags_keeps_user_flags_and_never_adds_j() {
        let p = Path::new("/d/jobserver/t.fifo");
        assert_eq!(
            makeflags(None, p),
            "--jobserver-auth=fifo:/d/jobserver/t.fifo"
        );
        assert_eq!(
            makeflags(Some(" -s "), p),
            "-s --jobserver-auth=fifo:/d/jobserver/t.fifo"
        );
        assert!(sets_own_jobs("-j4"));
        assert!(sets_own_jobs("-sj"));
        assert!(sets_own_jobs("--jobserver-auth=3,4"));
        assert!(sets_own_jobs("--jobs=2"));
        assert!(!sets_own_jobs("-s --no-print-directory"));
    }

    #[test]
    fn fifo_counts_tokens_and_is_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.fifo");
        let f = Fifo::open(&path).unwrap();
        assert_eq!(f.put(3).unwrap(), 3);
        assert_eq!(f.free().unwrap(), 3);
        assert_eq!(f.take(2).unwrap(), 2);
        assert_eq!(f.take(5).unwrap(), 1);
        assert_eq!(f.take(1).unwrap(), 0);
        f.put(2).unwrap();
        // A second daemon reopens the same pipe and sees the tokens.
        let g = Fifo::open(&path).unwrap();
        assert_eq!(g.free().unwrap(), 2);
        // Nobody but us has it open.
        drop(g);
        assert!(!opened_by_others(&path));
    }
}
