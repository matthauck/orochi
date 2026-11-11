# Orochi

**Eight heads, one body.** A keyboard-first control plane for running many Claude Code agents in parallel.

Orochi is an orchestrator for Claude Code agents: a long-running daemon that owns your repos, a pool of git worktrees per repo, and your Claude Code sessions. You hand it a task ("fix the flaky test in `tests/net.rs`"); it finds a worktree, starts an agent, and tells you when the agent needs a decision, has something to review, or is done. A web client (also a Mac app) and a CLI sit on top, and an optional inbox pulls in your GitHub PRs so "what needs me?" has a single answer.

<p align="center">
  <img src="docs/screenshots/inbox-and-approval.png" alt="The inbox: tasks waiting on you, a permission prompt, and PRs that need attention" width="900">
</p>

## Why

- **Diff and chat, together.** Review what the agent changed, the whole change or any single turn, right beside its chat session. Comment on lines, including on a PR's diff, and the comments go straight to Claude in that session. It stays local, so your review chatter stays out of GitHub.
- **Keyboard everything.** Helix-style keys and a command palette (`⌘K`), everywhere in the app.
- **Status at a glance.** Every task shows where it stands: running, needs approval, waiting for you, blocked, waiting on CI or a review, ready for review. No clicking through sessions to find out.
- **One inbox.** Permission prompts, agents waiting on you, failing CI, review requests and feedback on your PRs in a single list.
- **Tasks, not folders.** Start from a repo and an intent; Orochi leases a worktree from a managed pool, and archiving a finished session is one key.
- **Reacts as things happen.** Reviews and responses start themselves. When someone reviews your PR, a PR you are reviewing gets new commits, or CI finishes, the right session picks it up with the right prompt, without you kicking it off. Review requests and webhook-style feeds (such as octobot) can do the same.
- **Run it anywhere.** One daemon on a dedicated, always-on machine, with the clients connecting to it, so work continues with the laptop closed.

<p align="center">
  <img src="docs/screenshots/diff-review.png" alt="Reviewing a diff, with an inline comment and the agent's reply" width="900">
</p>

## Quick start

You need Rust (recent stable), Node 20+, `git`, `make`, and [Claude Code](https://claude.com/claude-code) (`claude` 2.1 or newer) logged in. Optional: `tmux` for the interactive harness, `gh` or `GH_TOKEN` for the PR inbox.

```sh
git clone https://github.com/matthauck/orochi && cd orochi
make install          # puts `orochi` in ~/.local/bin and the web UI under ~/.local/share/orochi
orochi doctor         # checks your setup
orochi daemon         # start the daemon in the background
make install-mac-app  # macOS: builds Orochi.app and copies it to ~/Applications
```

Open **Orochi** from Spotlight or the Dock; it finds the daemon and signs in by itself. Not on a Mac? `orochi open --app` opens the web UI in its own chromeless Chrome, Edge or Brave window, and plain `orochi open` uses your browser. To have the daemon start at login, run `orochi service install` and the command it prints. More in [docs/apps.md](docs/apps.md).

Then add a repo and give it work:

```sh
orochi repo add git@github.com:you/project.git
orochi task new --repo project "Fix the flaky test in tests/net.rs"
```

Watch the transcript, approve permission prompts and review diffs in the app. Press `?` for the keys. Just trying it out? `make run` builds and runs in the foreground without installing, and `make mock` shows the web UI with demo data and no daemon.

## Using it

- **App:** the main interface is the web client, as a native Mac app or an installable window: [docs/apps.md](docs/apps.md).
- **CLI:** `orochi task new`, `task list`, `task archive` and the rest, plus how worktrees, agent status and archiving work: [docs/usage.md](docs/usage.md).
- **PR inbox:** off by default. Turn it on to see PRs, review requests and CI state next to your tasks: [docs/pr-inbox.md](docs/pr-inbox.md).

## Documentation

| | |
|---|---|
| [docs/usage.md](docs/usage.md) | CLI reference, worktrees, agent status, archive and delete, line comments |
| [docs/apps.md](docs/apps.md) | Installable web app and the Mac app |
| [docs/pr-inbox.md](docs/pr-inbox.md) | The GitHub PR inbox |
| [docs/configuration.md](docs/configuration.md) | Config keys, notifications, rules, webhook |
| [docs/tui.md](docs/tui.md) | Terminal UI (aspirational, not much used yet) |
| [docs/design.md](docs/design.md) | Product spec and architecture |
| [docs/decisions.md](docs/decisions.md) | Technical decisions |
| [docs/api.md](docs/api.md) | HTTP and WebSocket contract |

## Development

```sh
make run      # build and run in the foreground, opens the UI
make dev      # daemon + Vite hot reload (UI at http://localhost:5173)
make mock     # web UI with mock data, no daemon
make test     # cargo test --workspace + web unit tests
make check    # fmt check, clippy -D warnings, svelte-check, vitest
make help     # list targets
```

Set `OROCHI_DATA_DIR` and `OROCHI_CONFIG` to a temp dir for experiments so your real data is untouched. Crate layout and conventions are in [CLAUDE.md](CLAUDE.md).

## Name

Orochi started life as `orch`, short for orchestrator: one daemon coordinating many agents. The eight-headed serpent Yamata no Orochi turned out to fit the job, with one body and many heads. (And yes, if you squint, a certain snake sannin.)
