# Remote daemons over SSH

Run the daemon on another machine (a dev box) and use it from your laptop through an SSH tunnel.
The daemon keeps listening on the remote's `127.0.0.1`; nothing is exposed to the network, SSH
does the encryption and the login, and a client session token is fetched over the same SSH connection,
so you never copy a token by hand. The daemon has no master token: clients on its own host use the
Unix socket, and every other machine gets a revocable session.

## Setting up the remote

The tunnel only connects; the daemon must already run on the remote. There:

```sh
make install                 # puts `orochi` in ~/.local/bin
orochi service install       # systemd user unit; run the command it prints
loginctl enable-linger $USER # keep it running after you log out (service install says so)
```

Then add a profile on your laptop (below) and run `orochi --profile devbox tui`, or open the
Mac app. Your SSH key must work without a prompt (ssh agent), since tunnels run in the background.
If your agent is set up in a shell profile (gpg-agent, 1Password), also name it with
`IdentityAgent` in `~/.ssh/config`: a tunnel keeps the environment of whatever started it.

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
# remote_orochi = "orochi"      # remote command that mints a session (`<it> session new ...`)
# ssh_args = ["-J", "bastion"]  # extra ssh arguments

[[profile]]
name = "other-port"
url = "http://127.0.0.1:7979"   # a daemon reachable directly (no tunnel)
# allow_plain_http = true       # only for http:// to another host over a VPN (see below)
# token_file = "~/orochi-2-session"   # a session token from `orochi session new` on that daemon's host
```

Rules: names are `[a-z0-9_-]+` and unique; `local` is reserved; a profile has exactly one of
`ssh` or `url`. The default `local_port` is `17800 + (fnv1a32(name) % 200)`, so a profile keeps
the same web origin (and the web client's stored settings) across runs; two profiles that land
on the same port are an error until one sets `local_port`.

**`url` profiles.** The session token goes with every request, so a `url` must be `https://`, or
`http://` to this machine (`localhost`, `127.0.0.0/8`, `[::1]`). If the network to another host is
already encrypted (a VPN), set `allow_plain_http = true` on that profile; without it,
`profiles.toml` is rejected. A URL with a user name or password in it is always rejected.
`OROCHI_DAEMON_URL`, which you set yourself, is not checked.

## Command line

| Command | What it does |
|---|---|
| `orochi --profile <name> <command>` (or `OROCHI_PROFILE`) | Run any client command (`tui`, `task new`, `open`, ...) against that profile. SSH profiles bring their tunnel up first. |
| `orochi tui` | Without `--profile` / `OROCHI_PROFILE`, reopens the profile the TUI last ran against (`<data_dir>/tui-last-profile`; switching from the palette updates it), else the default. Other commands always use the default. |
| `orochi profile list [--json]` | Profiles, and whether each SSH profile's tunnel is up. |
| `orochi profile path` | Path of `profiles.toml` (creates the template if missing). |
| `orochi profile connect [<name>] [--json] [--refresh]` | Make the profile reachable (tunnel up, health check, a freshly minted session) and print its URL, or JSON. `--refresh` is accepted and does nothing: every connect mints a session. |
| `orochi profile disconnect [<name>]` | Stop a profile's SSH tunnel (all with `--all`). |

Tunnels are shared: one background `orochi profile tunnel <name>` (hidden) per profile (pid and log under
`<data_dir>/profiles/<name>/`) serves the CLI, the TUI and the Mac app at once. It
runs `ssh -N -o ExitOnForwardFailure=yes -o ControlPath=none -o ServerAliveInterval=15 -o
ServerAliveCountMax=3 -o BatchMode=yes -o ConnectTimeout=10 -L 127.0.0.1:<local_port>:127.0.0.1:<remote_port> [ssh_args] <ssh>` and
restarts it with backoff when it drops. It keeps running until `orochi profile disconnect`. `connect`
replaces a supervisor whose tunnel is not answering (so a retry starts now, with the current
`profiles.toml` and environment), and when ssh exits during `connect` it stops the tunnel and
fails at once with what ssh said (login refused, unknown host, unreachable, host key, port taken). `BatchMode` means ssh never prompts:
keys come from your ssh agent (or an unencrypted key) and `~/.ssh/config` applies as usual
(`ProxyJump`, ...). The exception is connection sharing: the tunnel is always a connection of its
own (`ControlPath=none`), so a `ControlMaster` you logged in by hand does not carry it.
`OROCHI_SSH` overrides the `ssh` binary (tests).

**Who gets the token.** Any program on your machine can listen on a free port and answer like a
daemon, so an answer is not enough. A token is minted and handed out only while the profile's own
supervisor is running and its `ssh` is what listens on `127.0.0.1:<local_port>` (read with
`lsof`, or `/proc` on Linux); otherwise `connect` starts the tunnel, which fails if the port is
taken. `profile list` reports `up` by the same rule. This is checked when a client connects. If
`ssh` drops later, the port is free until the supervisor gets it back, and a client that is
already connected (an open TUI or app window) keeps sending its session token to that port;
`orochi session revoke` ends a session you no longer trust.

The token is a client session, minted with
`ssh [ssh_args] <ssh> '<remote_orochi> session new --client <name> --scope full'` on every connect.
**No token is ever written to disk**: there is no cache (a `profiles/<name>/token` an older build
left is deleted on connect), so a one-shot command pays one ssh round trip. The client name is
`<kind>@<short hostname>` (hostname sanitized to `A-Za-z0-9._@-`, `cli` if unreadable), with a
kind per client so each rotates only its own 8 sessions on the daemon: `cli@host` for commands run
with `--profile`, `tui@host` for the TUI, `mac@host` for the Mac app (`profile connect`). The default remote command runs through a login shell, so the remote's profile
PATH applies:
`exec "${SHELL:-/bin/sh}" -lc 'PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"; orochi session new --client <name> --scope full'`.
The token is the last non-empty line of its output. If `orochi` is elsewhere, set `remote_orochi`
to its full path.

### Sessions (there is no master token)

The daemon has no master token, on disk or in memory. A client on the daemon's own host (the CLI,
the TUI, the Mac app's `local` profile) talks to its Unix socket, which the daemon trusts when the
peer runs as the same user. Everything else holds a session: a random token the daemon keeps only
in memory, so it ends when the daemon restarts (clients sign in again on their own: `profile
connect` mints a new one each time; the TUI notices the 401 and re-runs itself, see below) and can be revoked at any time. A `url =`
profile's `token_file` (or `OROCHI_TOKEN`) is such a session token, from `orochi session new` on
that daemon's host; it ends when that daemon restarts.

**TUI re-auth.** A remote-profile TUI holds its session in memory only. When the daemon forgot it
(restart, revoke) and answers 401 (a request or the events WebSocket handshake), the TUI exits and
`orochi` re-runs the same command line against the same profile, which mints a fresh session. At
most one automatic re-run per 30 s (`OROCHI_TUI_REAUTH_AT` carries the time across the re-exec);
after that the error is shown as before. The `local` profile uses the socket without a token and
never does this.

**Web client.** It keeps its token in memory only (browsers persist `localStorage` to disk): the
Mac and iOS apps inject `window.__OROCHI_TOKEN__`. `orochi open` gives a plain browser
`/?code=<one-time code>`: the page trades it once (`POST /api/login`, valid 60 s) for a
`browser@<host>` session and strips it from the URL, so the URL in history or `ps` is worthless
afterwards. A pasted `?token=` still works and is stripped the same way. A reload of a plain-browser
tab loses the token; run `orochi open` again (or paste a token into the page that asks).

```sh
orochi session new --client ios --scope mobile   # token = last line of stdout; --json for the object
orochi session list [--json]                     # id, client, scope, created, last seen
orochi session revoke <client>                   # all sessions of a client
orochi session revoke --id <id>                  # one session
```

Scope `full` is everything except the daemon's internal routes; `mobile`
cannot open a shell, attach, approve permissions (it can answer an agent's questions) or change settings, and agents it starts run under
the auto-mode classifier. Up to 8 sessions are kept per client name (a ninth drops the oldest).
Revoking closes that session's open connections at once. A daemon without client sessions answers
404; update it.

### Restricted keys

A key that only needs to reach orochi can be limited in `authorized_keys`:

```
restrict,port-forwarding,permitopen="127.0.0.1:7878",permitlisten="localhost:1",command="..." <public key>
```

**Warning: keep `permitopen=` on restricted keys.** A restricted `authorized_keys` line must keep
`permitopen="127.0.0.1:<daemon port>"`. Without it the key may forward to the daemon's Unix socket
(`ssh -L`/`-W` to a socket path), and a socket peer is trusted as the host's own user. The daemon
refuses a socket peer that is `sshd` / `sshd-session` as a second line of defence, but do not rely
on it.

`port-forwarding` also allows remote forwards (`ssh -R`), which `permitopen=` does not limit;
`permitlisten="localhost:1"` does (OpenSSH 7.8 or later). There is no `permitlisten="none"` in
`authorized_keys`: sshd rejects a line that has it. Port 1 on localhost is one only root can
listen on. No key option limits remote forwards that listen on a **Unix socket**, so the key can
still create one where your user can write. To refuse those too, set this in the host's
`sshd_config` (orochi forwards TCP ports only):

```
Match User <user>
    AllowStreamLocalForwarding no
```

## Interfaces between the pieces

`orochi profile list --json`:

```json
[{"name": "local", "kind": "local", "url": "http://127.0.0.1:7878", "default": false, "tunnel": null},
 {"name": "devbox", "kind": "ssh", "url": "http://127.0.0.1:17842", "default": true,
  "ssh": "devbox", "tunnel": "up", "pid": 4242}]
```

`kind` is `local` | `ssh` | `url`; `tunnel` is `null` (no tunnel needed) | `"up"` | `"down"`;
`ssh` profiles also have `ssh` and `pid` (the tunnel supervisor's, or `null`).

`orochi profile connect <name> --json` prints one JSON object per line: a `progress` line per
step it has to take (none when the tunnel is already up), then the result (exit 0) or an `error`
(exit 1; the same text goes to stderr):

```json
{"progress": {"step": 1, "steps": 4, "text": "Starting the SSH tunnel to devbox"}}
{"progress": {"step": 2, "steps": 4, "text": "Signing in to devbox"}}
{"progress": {"step": 3, "steps": 4, "text": "Waiting for the orochi daemon on devbox"}}
{"progress": {"step": 4, "steps": 4, "text": "Getting a session token from devbox"}}
{"name": "devbox", "url": "http://127.0.0.1:17842", "token": "<64 hex>"}
```

```json
{"error": {"title": "SSH login to devbox was refused", "hint": "...",
  "detail": "me@devbox: Permission denied (publickey).", "log": "/.../profiles/devbox/tunnel.log"}}
```

`hint` and `detail` may be empty; `log` may be null. Steps may be skipped (an already-up tunnel skips 1 to 3); step 4 always runs.

### Mac app

One window per profile. On launch it reopens the window of the profile you used last (kept in the app's defaults), or the default profile's when that profile no longer exists. Window menu: one item
per profile (⌘1..⌘9 in `profile list` order) that focuses or opens its window, and "Edit
Profiles…" (opens `orochi profile path` in `$EDITOR` (as your login shell sets it) in a new Ghostty window, or Terminal without Ghostty; without `$EDITOR`, in the file's default app). Until its page loads, a window shows a status page: a
progress bar fed by the `progress` lines, or the `error` with Try Again, Edit Profiles… and Show
Log (retrying by itself every 30s for remote profiles, every 4s for `local`). The app runs `orochi`
with the `SSH_AUTH_SOCK` of your interactive login shell (apps started from the Dock otherwise get
launchd's agent). A window gets its URL and token from `orochi profile connect <name> --json`, loads the URL without `?token=`, and puts the token
in the page with a document-start user script (the in-memory global `window.__OROCHI_TOKEN__`,
main frame, only when `location.origin` is that URL's origin; the same script removes an
`orochi.token` an older build left in `localStorage`, which WebKit would persist to disk). The window title is `orochi — <profile>` when the
profile is not `local`.

The app injects, at document start, before the page's scripts:

```js
window.__orochiHost = { app: "macos", profile: "devbox",
  profiles: [{ name: "local", kind: "local" }, { name: "devbox", kind: "ssh" }],
  terminal: { fontFamily: ["Monaco"], fontSize: 14 } };
```

`terminal` (optional) is the font of the user's Ghostty on the Mac running the app: the
non-default `font-family` values (fallbacks in order) and `font-size` from `ghostty +show-config`,
read with the profile list (at launch and when the app becomes active) and used by the Terminal
tab at the next page load. It is the app's machine, not the daemon's, because that is where the
terminal is used and where the fonts are installed. Only the font: the terminal keeps orochi's
colors. Absent when Ghostty is not installed or sets no font; the web client then uses its own
monospace font at 13px, and ignores a malformed `terminal` without dropping the rest.

and accepts `window.webkit.messageHandlers.orochiHost.postMessage(msg)` with
`{type: "openProfile", name}` (focus or open that profile's window) and
`{type: "editProfiles"}`.

The iOS app (`apps/ios`) injects the same object with `app: "ios"` (all its profiles are `ssh`) and
handles the same two messages (`openProfile` switches host, `editProfiles` returns to its host
list). It keeps its own host list; details in `docs/ios.md` (to be written).

### Web client and TUI

When `window.__orochiHost` is present, the command palette gets, per profile other than the
current one, a command `profile.open:<name>` titled "Switch to profile: <name>" (category
"Profile"), plus `profile.edit` "Edit profiles…". In the Mac app, on the `local` profile, it
also gets `config.edit` "Edit config…" (category "Config"): the app opens `orochi config path`
the same way and, once a terminal editor exits, runs `orochi --profile local config reload`. The top bar shows the current profile name next
to the app name when it is not `local`. In a plain browser there are no profile commands.

The TUI mirrors the ids: `profile.open:<name>` ends the TUI and the CLI re-runs it with
`--profile <name>`; the header shows the profile when it is not `local`.
