# Sharing build resources across tasks — Design

2026-12-15 · @Matt · Status: proposed

## Summary

Parallel tasks overload the host when they build at the same time. Each build tool sizes itself to the whole machine: Bazel schedules `--jobs=HOST_CPUS` with a RAM budget of `HOST_RAM*.67`, and cargo runs one rustc per core. Five tasks building at once run five machines' worth of work on one: memory runs out, the kernel kills processes, and per-worktree build output fills the disk.

The target behaviour is **work-conserving fair sharing**: a task that builds alone gets the whole machine, and several tasks building at once share it, without the user running subtasks in waves and without agents doing anything special. orochi gets there in four parts:

1. **Shared Bazel pool.** One local Bazel executor per host, used by every task's Bazel through the Remote Execution API.
2. **Jobserver.** A daemon-run GNU make jobserver that cargo/rustc, make and ninja join, so all their jobs draw from one budget.
3. **Per-session cgroups (Linux).** Fair CPU and I/O weights and a soft memory limit per session, enforced by the kernel.
4. **Memory gate and pause (macOS and Linux).** Start heavy commands only when memory allows, and pause the newest build under critical pressure.

Parts 1 and 2 stop oversubscription where it starts, in the build tools. Parts 3 and 4 are the backstop for anything those do not cover.

## Goals

- **One task builds at full speed; many tasks share.** No idle capacity while a build waits, and no oversubscription when several run.
- **No agent cooperation.** Agents run `bazel` and `cargo` as usual; orochi wires them.
- **Protect the host.** Parallel builds must not exhaust memory or disk.
- **macOS and Linux.** Every part except the cgroups works on both.
- **Opt-out where behaviour changes.** The Bazel pool is on for every repo; one that does not work under remote execution sets `pool = false` and keeps building as today.

## Non-goals

- Distributed builds across machines. (Pointing at an existing remote executor is supported, see [Executor choice](#executor-choice), but orochi does not run a cluster.)
- Hard fairness guarantees between tasks.
- Tools that neither speak the jobserver protocol nor use Bazel (npm, Go, Gradle) get only parts 3 and 4.

## Measurements

### Bazel

A sample repo: 48 genrules, each holding 60 MB, doing a fixed amount of CPU work and writing a 5 MB output, built in 5 worktree copies on a 10-core laptop. "Steps at once" counts concurrently running actions; "disk" is the size of one worktree's output base.

| Setup | Steps at once | Action memory | Time per build | Disk per worktree |
|---|---|---|---|---|
| 1 build, local | 10 | 0.7 GB | 32 s | 481 MB |
| 5 builds, local, Bazel defaults | **50** | **2.6 GB** | all 146 s | 481 MB each |
| 5 builds, local, each `--jobs=2 --local_resources=cpu=2` | 10 | 0.7 GB | all 153 s | 481 MB each |
| 1 build, shared executor | 10 | 0.7 GB | 28 s | **1 MB** |
| 5 distinct builds, shared executor | **10** | **0.7 GB** | 30 – 130 s | 1 MB each |
| 5 identical builds, shared executor | 10 | 0.7 GB | **all 28 s** | 1 MB each |

The executor was NativeLink 1.10 with one local worker capped at 10 in-flight actions, all on 127.0.0.1, with `--remote_executor=grpc://127.0.0.1:50051 --remote_download_minimal --jobs=200`. Its store held 249 MB for all of it. Five Bazel servers took 1.2 – 1.9 GB on their own, even for this small repo.

- With Bazel defaults, parallel builds multiply both parallelism and memory with no speedup.
- Sizing each command fixes the overload but not the disk, and a build keeps the share it got at start even after the others finish.
- The shared pool caps the host at one machine's worth of work however many builds run, gives a lone build the full pool, cuts per-worktree disk to almost nothing, and runs work that several worktrees share once.

### Linux cgroups

In an Ubuntu VM with 9 cores and systemd user scopes (no root):

- Session A ran 27 busy processes and session B 9, each in its own scope with equal `CPUWeight`. B got **47 %** of the CPU; in one shared cgroup it would get 25 %, its share of the processes. A alone used **901 %** of 900 %: nothing idles.
- A process using 600 MB in a scope with `MemoryHigh=300M` stayed at **298 MB of RAM with 306 MB in swap**, and was not killed. With `MemoryMax=300M` and no swap it was killed. The VM used zram (compressed swap in RAM).

## Part 1: Shared Bazel pool

### The executor

The daemon starts and supervises one executor process per host while any repo uses the pool:

- **Workers:** one local worker; in-flight actions capped at `slots` (default: the number of cores).
- **Store:** under the data dir (`<data_dir>/bazel-pool/`), with an eviction cap (`store_max_gb`). Action cache and CAS are filesystem stores; the worker hardlinks inputs from the CAS.
- **Listening:** 127.0.0.1 on a port orochi picks and records (NativeLink has no Unix-socket listener). It is unauthenticated: any local process of the same user can submit actions, which is no more than that user can already run.
- **Lifecycle:** started when a task of a repo using the pool first needs it, restarted on crash with backoff, stopped on daemon stop. Its state is shown in the UI (and queue depth later, from the executor's metrics). On Linux it runs in its own systemd scope (part 3), outside the daemon's cgroup.

### Executor choice

orochi talks REAPI; it does not embed an executor. NativeLink is the default and the only one tested so far. Other REAPI executors (Buildbarn, BuildBuddy) can be used the same way, and `pool` may instead name an existing remote executor URL, in which case orochi only injects the flags.

### Installing the executor

NativeLink is licensed under the Functional Source License (FSL-1.1, which converts to Apache 2.0 after two years) and is not in Homebrew or the usual distro repos, so orochi does not ship it. Each NativeLink release publishes prebuilt binaries for Apple Silicon macOS and Linux x86_64 / arm64 (static musl builds), with a SHA-256 list and Sigstore signatures. orochi installs it only when the user asks, with `orochi install`, the one command for external tools orochi manages:

- **`orochi install`** downloads the release tarball for this platform from NativeLink's GitHub releases, verifies it against a SHA-256 pinned in orochi for a tested version, and installs it as `<data_dir>/bin/nativelink`. orochi pins the version because it generates the executor's config, whose schema changes between releases. Before downloading, the command prints the license and the source URL. `--version` installs another release, verified against that release's own SHA-256 list.
- **`orochi install --from-source`** builds the same pinned version instead: `cargo install --locked --git https://github.com/TraceMachina/nativelink --tag v<version> nativelink --root <data_dir>`. This is the route for platforms without a prebuilt binary (Intel Macs) and for users who prefer building from source. It needs a Rust toolchain at least as new as NativeLink's `rust-version` (1.97.1 for 1.10.0). When the default toolchain is older and rustup is present, orochi runs the build with `cargo +<rust-version>`, after offering to install that toolchain. A release build took about 5 minutes on a 10-core laptop.
- **Bring your own.** `executor = "/path/to/nativelink"`, or a `nativelink` on `PATH`, is used as is, for example one installed via Nix.

Neither route bundles NativeLink with orochi or links it into orochi's binary: the user's machine fetches it at the user's request, and orochi runs it as a separate process.

How users find out:

- **When it is missing:** if a repo uses the pool and no executor is found, the daemon does not fail. Builds use the fallback sizing (see below), and the UI shows a notice on the repo ("Bazel pool: executor not installed") whose action runs the install. The command palette has the same entry ("Bazel pool: install executor"), and `orochi doctor` reports the pool's state and prints the install command.
- **In the docs:** `docs/configuration.md` gets a "Bazel pool" section with the steps above, and `orochi repo` / the repo settings link to it.
- **Never silently:** orochi never downloads the executor on its own, since that would fetch third-party code under a non-OSI license without the user asking.

### Wiring Bazel in each task

orochi must not edit the repo's `.bazelrc`. Instead:

- A `bazel` shim goes first on each agent session's `PATH` (and on `!` commands' and the task terminal's). It runs the next `bazel` on `PATH` (bazelisk or Bazel) with an extra startup option `--bazelrc=<data_dir>/bazel-pool/orochi.bazelrc`. The repo's own rc files still apply; Bazel reads a `--bazelrc` file after them, so the few flags orochi sets take precedence, and flags on the command line override everything.
- The generated rc holds:

  ```
  build --remote_executor=grpc://127.0.0.1:<port>
  build --remote_download_minimal        # keep outputs in the shared store (Build without the Bytes)
  build --jobs=<4 × slots>               # the pool limits concurrency, not each client
  build --remote_local_fallback          # build locally if the pool is down
  startup --max_idle_secs=<server_idle_secs>
  startup --host_jvm_args=-Xmx<server_heap>
  ```

- **Fallback sizing.** With the pool off, not installed or down, a repo that uses it still gets the shim, and the rc keeps only the server limits. For every run the shim writes `<data_dir>/bazel-pool/run/<pid>.rc`: the rc's lines plus `build --local_resources=cpu=HOST_CPUS*1/n` and `memory=HOST_RAM*0.67/n`, where n counts the runs whose file is there and whose shim is still alive, itself included (stale files are removed). It passes that file as the one `--bazelrc` (several `--bazelrc` flags need a recent Bazel; a new path each time does not restart the server, checked) and deletes it when the build ends. This is the measured "each `--jobs=2`" row: it avoids the overload without the pool's other benefits. With the pool serving, the same share bounds only what runs locally: `no-remote` actions, and the local fallback if the pool goes down mid-build (checked: with the executor's port closed, all 49 actions of the sample ran locally and the build succeeded).

### Bazel servers and disk

The pool does not shrink the Bazel servers themselves, one JVM per worktree. orochi therefore:

- sets a short idle timeout (`server_idle_secs`, default 300) and a heap cap (`server_heap`) through the generated rc, so the server of a worktree whose task went idle exits on its own. A short timeout trades memory for a slower first build after the server exits;
- when a slot of a repo in the pool is released (task done or archived, or the agent leaves the worktree), stops that worktree's Bazel server and deletes its output base before the slot can be leased again. The output base is found under Bazel's output user root (`~/Library/Caches/bazel` or `/private/var/tmp` on macOS, the XDG cache on Linux) by its `DO_NOT_BUILD_HERE`, which names the workspace. The server's pid comes from `server/server.pid.txt` and is signalled only if that process's command line names the output base (`--output_base=`), so a reused pid is never hit. An idle server holds no lock on the output base, so the pid file is the way to find it. With `--remote_download_minimal` the output base is small anyway; an rc that moves it elsewhere (`--output_user_root`, `--output_base`) means it is not found and is left alone.

The executor's store is shared and bounded by `store_max_gb`, evicting the least recently used entries.

### Fairness

NativeLink orders queued actions by priority, then by arrival. With equal priority that is first-come: in the measurement the first of five builds finished at 30 s and the last at 130 s. That gives a lower average wait than an even split, but one large build can hold up a small one behind it. The pool ships with first-come. If head-of-line blocking hurts, the shim can set `--remote_execution_priority` per command: for example, lower for a task that already has many actions queued, or higher for the task the user is looking at.

## Part 2: Jobserver

### How it works

GNU make's jobserver is a pool of tokens shared by cooperating tools. A tool takes a token before starting a job and returns it when the job ends. Since make 4.4 the pool can be a named pipe, advertised to child processes as `MAKEFLAGS=--jobserver-auth=fifo:PATH`. Each top-level client also runs one job without a token (its implicit slot). Clients:

- **cargo** joins an inherited jobserver and passes it on to rustc, whose codegen threads also take tokens, so one cargo build limits both crates and codegen units.
- **make 4.4+** and **ninja 1.13+** join automatically when `MAKEFLAGS` names one.

If every session's environment names a pool of N tokens, a cargo build that runs alone takes all of them, and five builds share them as they go. That is the same behaviour as the Bazel pool, for Rust projects like orochi itself.

### Leaked tokens and the broker

A client killed mid-build never returns the tokens it holds, and agents interrupt builds often. With one global pipe, every interrupted build would shrink the pool for good. So the daemon does not hand out one global pipe. It runs a **broker** (`crates/orochi-daemon/src/jobserver.rs`):

- Each task gets its own named pipe, `<data_dir>/jobserver/<task>.fifo`, advertised in the `MAKEFLAGS` of its agent sessions, `!` commands and terminal. The daemon keeps both ends open, so clients never see end-of-file.
- The pipe holds the tokens; the daemon only counts. It sees the free tokens in each pipe (`FIONREAD`, on a read-only descriptor, the only kind macOS answers it on) and knows how many it put in; the difference is held by clients. It looks every 20 ms.
- Each pipe keeps one free token, its reserve, outside the budget, so a build that starts never waits for the broker. A pipe its clients drained is hungry and gets tokens from the budget: up to an even share among the busy tasks, then whatever is left (work-conserving). Tokens left sitting in a pipe for 100 ms are read back down to the reserve. When the budget is spent and a hungry task is below its share, free tokens are read back from tasks above theirs, so a late build wins back its share as the first one's jobs end.
- **Leaks:** when a task's pipe has had tokens out and no activity for 2 s, the daemon checks whether any other process has the pipe open (`/proc/*/fd` on Linux, `lsof` on macOS; about 0.2 s with 700 processes). If none does, the held tokens are written off. While it stays open (a long link step) the checks back off up to 16 s. The quick first check matters: an agent usually reruns a killed build within seconds, and once the new build has the pipe open its tokens cannot be told apart from the dead build's.
- When a task is archived or deleted its pipe goes, and every token granted to it returns to the budget.

### Details

- **Budget:** `[jobserver] tokens`, the number of cores by default. A build that runs alone gets its implicit job, its pipe's reserve and the shared budget of `tokens - 2`: `tokens` jobs in all. Each further concurrent build adds its implicit job and reserve, so the ceiling is `tokens - 2` plus two per building task; with a handful of tasks this overshoot is small, and part 4 covers memory.
- **Environment:** the daemon sets `MAKEFLAGS=--jobserver-auth=fifo:<path>` and `CARGO_MAKEFLAGS` (the same) in agent sessions, `!` commands and the task terminal, keeping the user's other `MAKEFLAGS` flags. It adds no `-j`: macOS's make 3.81 does not know the jobserver and reads a bare `-j` as unlimited, while without one it runs serially as before. A user's own `MAKEFLAGS` with `-j`, `--jobs` or a jobserver wins, so nothing changes for a session that sets its own.
- **Bazel:** Bazel does not speak the jobserver protocol; part 1 covers it.
- **Compatibility:** the fifo style needs make 4.4+; older makes ignore it. cargo (measured: at most two rustc with one token, its implicit job plus the token) and ninja 1.13+ join. A repo opts out with `[jobserver] enabled = false` in `.orochi/repo.toml`, e.g. for a tool that misreads the variable. sccache started inside a fifo-jobserver build can hang (sccache issue #2145); start its server first.
- **Restarts:** pipes survive a daemon restart, and tokens returned to them afterwards count as granted again.

## Part 3: Per-session cgroups (Linux)

When a systemd user manager is available (`systemd-run --user` works; `orochi service install` runs the daemon under it), each session (agent, `!` command, terminal) starts inside its own transient scope (`crates/orochi-daemon/src/cgroups.rs`):

```
systemd-run --user --scope --quiet --collect --expand-environment=no --slice=orochi-sessions.slice \
  --unit=orochi-<kind>-<id>-<random>.scope -p CPUWeight=100 -p IOWeight=100 -p MemoryHigh=<session_memory_high> -- <command>
```

`systemd-run --scope` registers the scope and then execs the command: same pid, process group and stdio, so nothing else about starting, signalling or reading a session changes (checked).

- **CPU and I/O:** equal weights give each session a fair share under contention and the whole machine when it is alone (measured above).
- **Memory:** `MemoryHigh` per session makes a session that exceeds it slow down and swap instead of starving the others. One cap on `orochi-sessions.slice` (`sessions_memory_max`, default 80 % of RAM, set with `systemctl --user set-property --runtime`) keeps all sessions together from taking the host down; when it is hit, the kernel kills inside that slice only, never the daemon or the user's other programs.
- **Arguments:** recent systemd expands `$VAR` and `$$` in the command line it is given, which would mangle agents' arguments and `!` commands; `--expand-environment=no` (systemd 254+) turns that off. At start the daemon runs `printf %s '$$'` through it, with the flag and then without, and uses scopes only if the argument comes back unchanged.
- **Swap:** `MemoryHigh` relies on swap for anonymous memory (JVM heaps, compiler state). Without swap, a session over its limit stalls instead. The daemon warns once at startup when there is no swap, and `orochi doctor` suggests zram.
- **Process trees:** a Bazel server detaches from its client but stays in the scope it was started in, so it is counted against its session.
- **The Bazel executor** runs in a scope of its own in the slice (no `MemoryHigh`; the slice cap covers it), so pooled actions are not counted against the daemon, the reason the daemon was being OOM-killed.
- **Unit names** carry a random suffix: a session relaunched under the same id while its old scope lingers (with a Bazel server in it, say) would otherwise fail to start.
- **Without systemd:** when the probe fails (macOS, no user manager, `[limits] cgroups = false`), sessions start as before and the daemon logs why once.
- **Shutdown:** sessions are no longer in the daemon's own cgroup, so the daemon's shutdown stops their scopes explicitly (`systemctl --user stop` on every `orochi-*.scope` but `orochi-tmux-*`: claude-tmux sessions outlive the daemon by design).

## Part 4: Memory gate and pause (macOS and Linux)

macOS has no cgroups and no public API to cap the memory of a process tree, so the daemon enforces memory limits itself. These also back up part 3 on Linux. Code: `crates/orochi-daemon/src/build_gate.rs` and `memory.rs`.

- **Shims.** Task sessions get `cargo`, `make`, `ninja` and `bazel` shims in `<data_dir>/build-gate/bin`, first on `PATH` but after the Bazel pool's shim, which then reaches this `bazel` as "the next one on `PATH`". Each finds the next real tool, skipping directories marked as orochi's (`.orochi-shims`). For builds it runs `orochi gate --tool <tool> -- <real tool> <args>`; light commands (`cargo fmt`, `metadata`, `--version`, `bazel info`, `ninja -t`, …) go straight to the tool. `orochi gate` sets `OROCHI_GATED` for the build, so tools it starts (make from a build script) are not gated again and cannot deadlock behind their own parent. Without the daemon the shims and `orochi gate` just run the tool.
- **Memory gate.** `orochi gate` asks the daemon over `<data_dir>/gate.sock` (mode 0600) and waits. Builds start first-come. The one at the head starts when `available - reserved ≥ estimate + gate_free_memory` (default 15 % of RAM) and pressure is not critical. `reserved` is what running builds are still expected to grow by (their estimate minus their memory now). A running build that has set no new memory peak for 30 s gives its reservation up evenly over the next 60 s: it is most likely past compiling and running tests, and would otherwise hold gigabytes it never uses. A paused build keeps its reservation. A build with nothing else running always starts: waiting would not free anything. Meanwhile the client prints `orochi: waiting for memory (2 builds ahead; …)` so the agent sees why. It then runs the build as its child, tells the daemon the pid, and exits with the build's status. The build ends for the daemon when the client's connection closes, so a killed client cannot hold a place. Pressure counts as critical only while less than 25 % of RAM is available; with more free, the kernel's stall signal is capped at a warning. Free memory comes from `MemAvailable` and the memory-pressure stats (PSI) on Linux, and on macOS from the kernel's memory-status level (`kern.memorystatus_level`, the "free percentage" `memory_pressure` prints) and pressure level (`kern.memorystatus_vm_pressure_level`).
- **Learned estimates.** The daemon samples each running build's process tree every second and keeps its peak. That is the resident set on Linux; on macOS it is the physical footprint from `proc_pid_rusage`, which counts compressed memory. The last five peaks per repo, tool and subcommand are kept in `<data_dir>/build-gate/estimates.json`, with cargo's `--workspace` and `-p` runs kept apart from each other and from plain ones. The next run's estimate is their median, at most half of RAM. The largest would let one unusual run (a cold build of everything) keep builds from overlapping for the next five; when the median turns out too low, the pause below is the safety net. An unknown command is assumed to need 1 GB. A Bazel build's server (a daemon of its own) is not in the client's tree, so its estimate covers only the client; with the pool, actions run in the executor anyway.
- **Pause under pressure.** When memory pressure turns critical and two or more builds are running, the daemon sends `SIGSTOP` to the most recently started build's process tree, parents first so none starts new children. It sends `SIGCONT` once pressure is back to normal and the gate margin is free, one step every 5 s, or at once when no other build is left running. A slow build beats a killed one. The client prints that its build is paused. A paused build whose client gets a signal is continued so it can act on it, and one whose client ends is continued too. The daemon continues every paused build when it shuts down. Paused and waiting builds show in the web header (`GET /api/builds`, `builds` event).
- **Agent timeouts.** Time spent queued or paused counts against the harness's command timeout (Claude Code's Bash tool stops after 10 minutes at most). Long builds should run as background jobs, which orochi already tracks.

## Configuration

Global, in `config.toml`:

```toml
[bazel]
pool = "local"            # "off" | "local" | a remote executor URL (grpc:// or grpcs://)
executor = "nativelink"   # binary name or path, used when pool = "local"
slots = 0                 # concurrent actions; 0 = number of cores
store_max_gb = 20
server_idle_secs = 300
server_heap = "4g"

[jobserver]
enabled = true
tokens = 0                # 0 = number of cores

[limits]                  # parts 3 and 4
cgroups = true                # per-session scopes, Linux
session_memory_high = "25%"   # per session, Linux
sessions_memory_max = "80%"   # all sessions together, Linux
gate = true                   # the memory gate's shims
gate_free_memory = "15%"      # admit heavy commands above this much free memory
pause_on_pressure = true
```

Per repo, in `.orochi/repo.toml`:

```toml
[bazel]
pool = false              # opt a repo out of the Bazel pool (on by default)

[jobserver]
enabled = false           # opt a repo out of the jobserver
```

## Risks and open questions

- **Bazel toolchains.** The test used only `python3` genrules. Real C++ and Java toolchains need checking under remote execution on the same host: autoconfigured toolchains use absolute paths, which should resolve on the same machine. Apple / Xcode rules are the biggest unknown.
- **Weaker sandboxing in the pool.** Actions run in the worker's directory with only their declared inputs present, but without Bazel's own sandbox (`darwin-sandbox`, `linux-sandbox`), so they can still read absolute paths elsewhere. A non-hermetic action can produce a result that depends on the host, and the shared action cache then serves it to every worktree. Mitigation: per-repo opt-out.
- **Bazel tests.** `bazel test` actions run in the pool too. Tests that need the network, a display or local services need `no-remote` / `local` tags, or a repo-level `--strategy` override.
- **Pool down.** `--remote_local_fallback` keeps builds working, but the overload returns until the daemon restarts the executor.
- **Executor install.** A separate install under a non-OSI license; orochi only installs it on request.
- **Jobserver compatibility.** Older tools that misread a fifo-style `MAKEFLAGS`; sccache started from inside a fifo-jobserver build is known to hang (sccache issue #2145), so its server should be started before the build or outside the session environment.
- **Port.** A fixed executor port can collide; orochi picks a free one and regenerates the rc on change.

## Phases

1. **Bazel pool:** supervise the executor, `orochi install` and a `doctor` check, the `bazel` shim and generated rc, per-repo opt-out, executor state in the UI.
2. **Jobserver:** the broker, per-session pipes and `MAKEFLAGS` for cargo, make and ninja.
3. **Bazel hygiene:** shut down idle Bazel servers, delete output bases on slot release, enforce the store cap, fallback sizing when the pool is off or down.
4. **Per-session cgroups (Linux).**
5. **Memory gate and pause under pressure**, with learned per-command estimates.
6. **Priorities:** per-task `--remote_execution_priority` if first-come proves unfair in practice.

Phases 1 to 5 are implemented. Phase 6 waits until first-come proves unfair in practice.
