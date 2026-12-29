# Security

orochi runs coding agents on your machine. Read this before pointing it at code you don't trust.

## What agents can do

- Agents run as **your OS user**, with no OS sandbox. They inherit your login shell's environment, so tokens and keys exported in your rc files are visible to them (see [Environment of agent sessions](docs/configuration.md#environment-of-agent-sessions)).
- Claude Code's **permission mode** is the only boundary for what an agent does outside its workspace. The default is `auto`, where a classifier approves or blocks actions. Edits inside the task's workspace are allowed.
- Permission prompts and the classifier are **not a sandbox**. An agent that gets a shell command past them can do anything you can.

### Reads under Codex

In `manual` and `acceptEdits`, orochi approves a read-only command Codex asks about only when what it reads is, after following symlinks, in the task's checkout, clone or attachments, in a few dependency and toolchain source directories, or in your Codex skill folders ([the list](docs/configuration.md#codex-what-runs-without-asking)). Anything else is your call, unless one of your own `allow` rules covers it. Anything in a skill folder can be read without asking.

**Not covered:** this is not a read barrier. Codex may run some reads without asking orochi at all (in `manual` those it considers safe, in `acceptEdits` whatever its sandbox allows), and its sandbox lets a command read any of your files except the protected paths. `auto` and `bypassPermissions` do not use the rule.

## The daemon

- **Unix socket**: trusted for the same OS user, since the CLI, TUI and Mac app use it. Agent processes are refused on a best-effort basis, so don't treat that as a hard barrier.
- **TCP listener** (`bind`, `127.0.0.1` by default): every request needs a bearer session token. There is no master token. Sessions live in daemon memory only, end when it restarts, and can be revoked: `orochi session revoke <client>` or `--id <id>` (`orochi session list` shows them).
- **The `[ssh_agent]` key**: sessions sign through orochi's agent (except those with an untrusted checkout, see below); its `key_file` is among the paths they are denied (Codex's sandbox enforces that for shell commands too, Claude's tool rules only for its file tools).
- **Scopes**: a `mobile` session cannot open a shell, attach, approve permissions or change settings, and agents it starts run under the auto-mode classifier. Mint sessions for other devices with the narrowest scope that works.
- **Remote access** goes over SSH tunnels. On restricted SSH keys, keep `permitopen="127.0.0.1:<daemon port>"`, or the key may forward to the daemon's Unix socket and be trusted as you, and add `permitlisten="localhost:1"` to limit remote forwards. See [docs/remote.md](docs/remote.md#restricted-keys).

## Other people's code

A task is **untrusted** when it is a review or triage task, when it works on a pull request whose head is in a fork that is not yours, or when an untrusted task started it (see below). That holds for every task kind, however the task was made. An untrusted checkout ignores the project's own Claude settings, hooks and MCP servers, runs no setup or teardown hooks, and gets no SSH agent. The task is told when a work task runs this way.

- **Whose fork.** A head in the base repository, or in a repository owned by your login on that forge, is yours. Anything else is not, including a fork of an organization you belong to. For a task made from a pull request, not knowing also counts as untrusted: the PR is not synced, its fork was deleted, or your login is unknown. A task that started on a branch of its own and got a PR later stays trusted unless the head is known to be elsewhere, and a fork's branch name alone does not link its PR to your task.
- **It passes on.** A task started by an untrusted task's agent (`spawn_task`, in this or another repository) is untrusted from its creation, and so are the tasks it starts in turn. If orochi cannot tell whether the starter is untrusted, the new task is untrusted. Tasks you create yourself are judged by their own checkout.
- **Its word is not yours.** A message an untrusted task sends another task says that it comes from an untrusted source and is never presented as your direction, even from the recipient's parent; so is the brief of a task it starts. Hints to a parent carry none of its status reason or report titles, the report items it shares are labelled, its shared decisions are not handed on to other tasks, and it cannot change the repository's rules (`set_repo_rules`). Hearing from it does not make the recipient untrusted.
- **It stays.** Once a task has held a fork's code it stays untrusted, whatever branch it moves to. The mark saying a worktree holds such code is kept where an agent's file tools and Codex's sandbox cannot write it, and a checkout that git cannot read is treated as untrusted.
- **No SSH agent.** Its session, `!` commands and terminal get an empty `SSH_AUTH_SOCK` and `GIT_SSH_COMMAND="ssh -o IdentityAgent=none"`, in place of both orochi's agent and yours. orochi's agent serves it nothing. orochi's own fetches still work. This takes away the agent, not every credential: an agent process runs as you, so key files without a passphrase, HTTPS credential helpers and `gh`'s login are still there, a Claude session can point ssh at another agent socket (it has no OS sandbox), and your rc files can set the variable again in a shell.
- **Not covered.** The agent can still run the checkout's code (tests, builds) if the classifier allows it, and that code runs as you. Build caches such as the Bazel pool are shared with your other tasks. The labels are text the receiving agent is asked to respect, not a barrier: it still arrives in that agent's conversation, where a classifier or the agent may act on it. A task that only hears from an untrusted one stays trusted, so what it repeats or does afterwards is not marked. Untrusted text also reaches other tasks by ways orochi does not label: files any process of yours can write (the shared clone, Claude's per-repository memory, the repository rules file), Claude Code's own `SendMessage` between sessions, `list_tasks` results, and whatever it posts to the forge with your login. Review untrusted PRs accordingly.

## Repo hooks under Codex

Codex runs a shell command inside an OS sandbox, but the daemon runs a repository's Claude hooks for Codex sessions itself, outside it. So the hook settings, and `CLAUDE_PROJECT_DIR`, come from a copy of the **default branch** that the daemon fetches from the remote into its own data directory, which the sandbox denies. Nothing the session can write (its worktree, the clone's `.bare/` and `wt/main`) changes which hooks run, or the files they name through `$CLAUDE_PROJECT_DIR`.

**Not covered:** a hook still runs in the session's worktree, outside the sandbox. A hook that runs the project's code (a formatter, `npm run lint`, `make`, a script named by a relative path, anything found in the worktree) runs what the session put there. Only hooks that stay within the default branch's files and your own tools are out of its reach. Claude sessions have no sandbox and are unchanged: they run the hooks of the checkout they are in.

## Untrusted repositories

For repositories you don't trust, run orochi under a **separate macOS user or in a VM** with none of your credentials in it. `[shell] enabled = false` in the config turns off `!` shell runs from the web and TUI message box; agents can still run commands under their permission mode.

## Reporting a vulnerability

Use GitHub private vulnerability reporting: on [github.com/matthauck/orochi](https://github.com/matthauck/orochi) open the **Security** tab and choose **Report a vulnerability**. Please don't open public issues for security bugs.
