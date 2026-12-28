# Security

orochi runs coding agents on your machine. Read this before pointing it at code you don't trust.

## What agents can do

- Agents run as **your OS user**, with no OS sandbox. They inherit your login shell's environment, so tokens and keys exported in your rc files are visible to them (see [Environment of agent sessions](docs/configuration.md#environment-of-agent-sessions)).
- Claude Code's **permission mode** is the only boundary for what an agent does outside its workspace. The default is `auto`, where a classifier approves or blocks actions. Edits inside the task's workspace are allowed.
- Permission prompts and the classifier are **not a sandbox**. An agent that gets a shell command past them can do anything you can.

## The daemon

- **Unix socket**: trusted for the same OS user, since the CLI, TUI and Mac app use it. Agent processes are refused on a best-effort basis, so don't treat that as a hard barrier.
- **TCP listener** (`bind`, `127.0.0.1` by default): every request needs a bearer session token. There is no master token. Sessions live in daemon memory only, end when it restarts, and can be revoked: `orochi session revoke <client>` or `--id <id>` (`orochi session list` shows them).
- **The `[ssh_agent]` key**: sessions sign through orochi's agent; its `key_file` is among the paths they are denied (Codex's sandbox enforces that for shell commands too, Claude's tool rules only for its file tools).
- **Scopes**: a `mobile` session cannot open a shell, attach, approve permissions or change settings, and agents it starts run under the auto-mode classifier. Mint sessions for other devices with the narrowest scope that works.
- **Remote access** goes over SSH tunnels. On restricted SSH keys, keep `permitopen="127.0.0.1:<daemon port>"`, or the key may forward to the daemon's Unix socket and be trusted as you, and add `permitlisten="localhost:1"` to limit remote forwards. See [docs/remote.md](docs/remote.md#restricted-keys).

## Pull request review tasks

Review tasks check out other people's code. They ignore the PR's own project Claude settings, hooks and MCP servers, and don't run setup hooks. The mark saying a worktree holds such code is kept where an agent's file tools and Codex's sandbox cannot write it, and a checkout that git cannot read is treated as untrusted. The review agent can still run the PR's code (tests, builds) if the classifier allows it, and that code runs as you. Review untrusted PRs accordingly.

## Untrusted repositories

For repositories you don't trust, run orochi under a **separate macOS user or in a VM** with none of your credentials in it. `[shell] enabled = false` in the config turns off `!` shell runs from the web and TUI message box; agents can still run commands under their permission mode.

## Reporting a vulnerability

Use GitHub private vulnerability reporting: on [github.com/matthauck/orochi](https://github.com/matthauck/orochi) open the **Security** tab and choose **Report a vulnerability**. Please don't open public issues for security bugs.
