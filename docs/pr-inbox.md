# The PR inbox

Optional. It mirrors your GitHub PRs and review requests into one list that says whose move it is.

## Turning it on

Off by default. Run `orochi init`, then in `~/.config/orochi/config.toml` uncomment the `[[forge]]` block and restart the daemon:

```toml
[[forge]]
id = "github"
kind = "github"
host = "github.com"                 # or a GHE host
exclude_owners = ["some-org"]            # owners/orgs that are never queried (default: none)
```

If your team runs octobot, add its change-event stream so a review, comment or push shows up within seconds instead of at the next poll:

```toml
[forge.octobot]                                   # goes right after the [[forge]] block
endpoint = "https://octobot.example.com"
# username = "mylogin"                            # default: your login on this forge
# ssh_auth_sock = "~/.gnupg/S.gpg-agent.ssh"      # default: $SSH_AUTH_SOCK
# key = "ssh-ed25519 AAAA..."                     # with an agent: only try this key
# key_file = "~/.config/orochi/octobot_ed25519"   # a key file instead of an agent; if encrypted, the web UI asks for its passphrase (can be [ssh_agent]'s key)
# fallback_poll_secs = 1800                       # full poll interval while the stream is up
```

Orochi proves who you are by signing a challenge with an ssh key, so the matching public key must be on your GitHub account. Polling stays the baseline: the stream only tells Orochi which PRs to refetch. Details, ssh-agent setups and status checks: [configuration.md](configuration.md#octobot-change-events).

It uses `GH_TOKEN` / `GITHUB_TOKEN` or your `gh auth login`. Add the repos you review with `orochi repo add` so review tasks can be opened from a PR. Notifications (ntfy, native macOS, or browser/terminal desktop notifications, no push service needed), rules and the webhook accelerator are in [configuration.md](configuration.md).

## Using the inbox

Each row says why it's there: changes requested, CI failed (with the check name), review requested, new comments since you last looked, conflicts, ready to merge. `space i` is the inbox, `g p` lists every open PR by your role, `g t` toggles a wide sortable PR table in the main pane (PRs view), the Refresh button or `g R` syncs from the forge (forges with `interval_secs = 0` only sync on demand), drag the list divider (or focus it and use arrow keys; double-click resets) to resize the list, `S` changes the sort and `/` filters (`is:failing`, `is:unseen`, `author:bob`, `label:bug`, `repo:api`, `is:draft` / `-is:draft`, `host:ghe.corp.example`; the View menu has quick Drafts and Host pickers that just edit the filter text). Drafts are hidden in the inbox until you filter with `is:draft`; the PRs view, PR table and palette list them like any PR. Lists show open PRs; `is:merged` or `is:closed` shows those instead (`is:open` says it explicitly), and `is:watched` the PRs kept by a watch. The palette's `#` PR finder takes the same terms (`# is:merged author:bob`) and completes them as you type (`tab` accepts, `shift+tab` picks the next suggestion; `enter` still opens the selected PR). A PR a teammate reviewed for your team stays in the PRs view under Watching for 30 days (GitHub no longer lists it as requested from you); to keep any other PR for 30 days, run `pr.watch` on it or paste its link into the palette. The Forge page's event feed says when orochi starts or stops tracking a PR and why. Merged and closed PRs are forgotten 30 days after their last activity (`pr_retention_days`) unless a task uses them. The Tasks list is split into Mine (your own work and PRs) and Others' PRs (reviews and work on someone else's PR), and filters with `is:mine`, `is:others` and `is:archived` (or `is:archive`). Open a PR for the rendered description, checks with links, reviewers, open threads and a Files changed tab (`2`) with threads inline. `u` toggles seen/unread, `g r` refreshes one PR, `g o` opens it on GitHub, `space w` works on the PR: it opens the PR's running session (review or work), or starts one on the PR head with no first message so you type your own. "Start review" (palette `pr.review`, sends `Review this PR: <url>` or your own `[pr_commands] review`) and "Address feedback" (`pr.address`) are on the PR page and in the palette (both reopen the PR's running session of that kind instead of starting a second one; "New review" or the palette's `pr.review.new` starts another). Sessions started from a PR are listed on the PR page with their state, PR rows show a small `review` / `work` badge while one is open, and the task header carries a "Reviewing repo#42 ..." (or "PR repo#42") link that opens the PR on GitHub (`g o` does the same in the TUI); snooze presets (1h, tonight, tomorrow, until activity) are in the palette. When someone reviews your PR, orochi waits for the burst to settle and asks the PR's work session to address the feedback; when a PR you are reviewing gets new commits, it moves your review session's worktree to the new head and asks that same session to re-review ([configuration](configuration.md#pr-commands-built-in-rules)). The inbox only reads from GitHub: To see every state without a daemon or GitHub: `make mock`.

## Reviewing other people's code

A review or triage task works in a PR head someone else wrote, possibly from a fork. Its agent starts with `--setting-sources user --strict-mcp-config`, so the checkout's `.claude/settings*.json` (hooks, permissions, env) and `.mcp.json` servers never load, on the first launch or any later one (resume, or after the worktree moves to new pushes). The slot is not pre-trusted, and `.orochi/repo.toml`'s `setup` / `teardown` hooks don't run in it. The review agent may still run the PR's code (tests, builds) when its permission mode allows it; see [SECURITY.md](../SECURITY.md).
