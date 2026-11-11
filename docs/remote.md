# Remote daemons over SSH

Run the daemon on another machine (a dev box) and use it from your laptop through an SSH tunnel.
The daemon keeps listening on the remote's `127.0.0.1`; nothing is exposed to the network, SSH
does the encryption and the login, and the bearer token is fetched over the same SSH connection,
so you never copy it by hand.

## Setting up the remote

The tunnel only connects; the daemon must already run on the remote. There:

```sh
make install                 # puts `orochi` in ~/.local/bin
orochi service install       # systemd user unit; run the command it prints
loginctl enable-linger $USER # keep it running after you log out (service install says so)
```

Then add a profile on your laptop (below) and run `orochi --profile devbox tui`, or open the
Mac app. Your SSH key must work without a prompt (ssh agent), since tunnels run in the background.

## Profiles

A profile is a daemon you can connect to. `local` (the daemon on this machine, from `config.toml`)
always exists. Others live in `<config dir>/profiles.toml` (`~/.config/orochi/profiles.toml`;
`orochi profile path` prints it and creates a commented template when it is missing):

```toml
# Profile used when none is given (`--profile`, OROCHI_PROFILE). Default: "local".
default = "devbox"

[[profile]]
name = "devbox"
ssh = "devbox"                  # ssh destination: a Host from ~/.ssh/config, or user@host
# remote_port = 7878            # the daemon's port on the remote's loopback
# local_port = 17842            # port on this machine; default: derived from the name (stable)
# remote_orochi = "orochi"      # remote command used to read the token (`<it> token`)
# ssh_args = ["-J", "bastion"]  # extra ssh arguments

[[profile]]
name = "other-port"
url = "http://127.0.0.1:7979"   # a daemon reachable directly (no tunnel)
# token_file = "~/.local/share/orochi-2/token"
```

Rules: names are `[a-z0-9_-]+` and unique; `local` is reserved; a profile has exactly one of
`ssh` or `url`. The default `local_port` is `17800 + (fnv1a32(name) % 200)`, so a profile keeps
the same web origin (and the web client's stored settings) across runs; two profiles that land
on the same port are an error until one sets `local_port`.

## Command line

| Command | What it does |
|---|---|
| `orochi --profile <name> <command>` (or `OROCHI_PROFILE`) | Run any client command (`tui`, `task new`, `open`, ...) against that profile. SSH profiles bring their tunnel up first. |
| `orochi profile list [--json]` | Profiles and their state. |
| `orochi profile path` | Path of `profiles.toml` (creates the template if missing). |
| `orochi profile connect [<name>] [--json] [--refresh]` | Make the profile reachable (tunnel up, health check, token) and print its URL, or JSON. `--refresh` re-reads the token over SSH. |
| `orochi tunnel status [--json]` | Running tunnels. |
| `orochi tunnel down [<name>]` | Stop a profile's tunnel (all with `--all`). |

Tunnels are shared: one background `orochi tunnel run <name>` per profile (pid, log and cached
token under `<data_dir>/profiles/<name>/`) serves the CLI, the TUI and the Mac app at once. It
runs `ssh -N -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o BatchMode=yes -L
127.0.0.1:<local_port>:127.0.0.1:<remote_port> [ssh_args] <ssh>` and restarts it with backoff
when it drops. It keeps running until `orochi tunnel down`. `BatchMode` means ssh never prompts:
keys come from your ssh agent (or an unencrypted key) and `~/.ssh/config` applies as usual
(`ProxyJump`, `ControlMaster`, ...). `OROCHI_SSH` overrides the `ssh` binary (tests).

The token is read with `ssh [ssh_args] <ssh> '<remote_orochi> token'` (default remote command:
`PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH" orochi token`) and cached 0600.

## Interfaces between the pieces

`orochi profile list --json`:

```json
[{"name": "local", "kind": "local", "url": "http://127.0.0.1:7878", "default": false, "tunnel": null},
 {"name": "devbox", "kind": "ssh", "url": "http://127.0.0.1:17842", "default": true,
  "ssh": "devbox", "tunnel": "up"}]
```

`kind` is `local` | `ssh` | `url`; `tunnel` is `null` (no tunnel needed) | `"up"` | `"down"`.

`orochi profile connect <name> --json` (exit 0 when reachable, else non-zero with the reason on
stderr):

```json
{"name": "devbox", "url": "http://127.0.0.1:17842", "token": "<64 hex>"}
```

### Mac app

One window per profile. On launch it opens the default profile's window. Window menu: one item
per profile (⌘1..⌘9 in `profile list` order) that focuses or opens its window, and "Edit
Profiles…" (opens `orochi profile path` in the default editor). A window gets its URL and token
from `orochi profile connect <name> --json`, loads the URL without `?token=`, and puts the token
in the page with a document-start user script (`localStorage['orochi.token']`, main frame, only
when `location.origin` is that URL's origin). The window title is `orochi — <profile>` when the
profile is not `local`.

The app injects, at document start, before the page's scripts:

```js
window.__orochiHost = { app: "macos", profile: "devbox",
  profiles: [{ name: "local", kind: "local" }, { name: "devbox", kind: "ssh" }] };
```

and accepts `window.webkit.messageHandlers.orochiHost.postMessage(msg)` with
`{type: "openProfile", name}` (focus or open that profile's window) and
`{type: "editProfiles"}`.

### Web client and TUI

When `window.__orochiHost` is present, the command palette gets, per profile other than the
current one, a command `profile.open:<name>` titled "Switch to profile: <name>" (category
"Profile"), plus `profile.edit` "Edit profiles…". The top bar shows the current profile name next
to the app name when it is not `local`. In a plain browser there are no profile commands.

The TUI mirrors the ids: `profile.open:<name>` ends the TUI and the CLI re-runs it with
`--profile <name>`; the header shows the profile when it is not `local`.
