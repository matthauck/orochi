# iOS app

A client for an orochi daemon on another machine. The phone never runs orochi: it opens an SSH
connection to the host, reads the daemon's token over it and forwards an in-app port to the
daemon, the same way an `ssh` profile does on a laptop ([remote daemons over SSH](remote.md)).
The UI is the daemon's own web client in a WKWebView.

Status: phase 1 (connection, device key, host list, demo mode; the web client's desktop layout).
A phone layout of the web client comes next.

## How it connects

1. TCP to `host:port` (your VPN must be up), SSH key exchange, host key check (below).
2. Public-key login as `user` with the phone's device key.
3. Runs the token command (default: the CLI's, `orochi token` through a login shell) and takes
   the last non-empty line of its output.
4. Listens on `127.0.0.1:<local port>` inside the app; each connection to it becomes an SSH
   `direct-tcpip` channel to `127.0.0.1:<daemon port>` on the host. `GET /api/health` must answer.

The web view then loads `http://127.0.0.1:<local port>/` with the token handed to the page at
document start (`localStorage['orochi.token']`, only on that origin), never in the URL. The local
port is `17800 + fnv1a32(name) % 200`, the same rule as the CLI, so a host keeps its web origin and
the web client's stored settings across launches.

iOS suspends apps in the background and their connections drop. When the app comes back to the
front it reconnects (no prompt) and the web client reconnects its event stream and refetches. A
connection that drops while the app is open is retried with backoff.

## Device key

The app makes one P-256 key in the Secure Enclave the first time you need it. It cannot be
exported, is not in backups and never leaves the phone; the phone signs with it whenever it is
unlocked, without a Face ID prompt. The simulator has no Secure Enclave and uses a software key
(labelled as such). Deleting the app deletes the key; a new install makes a new one.

Settings → Device key shows the public key. Put it in `~/.ssh/authorized_keys` on every host you
use. The restricted form (Copy restricted line) only lets the key read the token and reach the
daemon port, with no shell and no other forwards:

```
restrict,port-forwarding,permitopen="127.0.0.1:7878",command="~/.local/bin/orochi token" ecdsa-sha2-nistp256 AAAA... orochi-ios
```

Adjust the port and the path to `orochi` for the host. The daemon's API can still run commands in
task worktrees, so the phone's lock screen is what protects it.

## Host key

The first connect shows the host key's fingerprint; compare it with the host's
(`ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`) and trust it. A changed key refuses to
connect; if the host was reinstalled, use Forget host key in the host's settings.

## Hosts

| Field | Default | Meaning |
|---|---|---|
| Name | | `[a-z0-9_-]+`, unique; picks the local port |
| Host, SSH port | 22 | Where to SSH (a VPN name or address) |
| User | | SSH login |
| Daemon port | 7878 | The daemon's port on the host's loopback |
| Token command | the CLI's | Remote command printing the token (needed when `orochi` is not on the login shell's PATH) |

The web client's "Switch to profile" palette commands switch hosts, and "Edit profiles…" goes
back to the host list (`window.__orochiHost.app` is `"ios"`).

## Demo mode

"Try the demo" runs the bundled web client against its built-in mock backend, with no host. It is
for trying the app, App Review and simulator work.

## Building

Needs Xcode (26 or later) and the web client built once (`make web`; the build copies `web/dist`
into the app).

```sh
make web
open apps/ios/Orochi.xcodeproj
```

To install on a phone, copy `apps/ios/Config/Local.xcconfig.example` to `Local.xcconfig`
(git-ignored) and set your team and a bundle id you own. `apps/ios/OrochiKit` (the SSH tunnel,
device key and demo server) also builds and tests on macOS:

```sh
cd apps/ios/OrochiKit && swift test
```
