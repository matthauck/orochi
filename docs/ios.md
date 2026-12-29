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
3. Runs the token command (default: `orochi session new --client ios --scope mobile` through a
   login shell), which mints a mobile-scope client session on the host, and takes the last
   non-empty line of its output as the token. The daemon has no master token; the phone only ever holds its own revocable session.
4. Listens on `127.0.0.1:<local port>` inside the app. The app serves its own bundled web client
   (`web/dist`, copied into the app) there, with the usual SPA fallback to `index.html`; only
   `/api` and `/api/*` (including the `/api/events` WebSocket) go through the tunnel, each such
   connection becoming an SSH `direct-tcpip` channel to `127.0.0.1:<daemon port>` on the host.
   `GET /api/health` must answer. The daemon's own web client is not used by the app.

The listener looks at the first request of each connection: API requests are forwarded as they
are (non-upgrade ones with `Connection: close`, so the browser opens a fresh connection for the
next request), everything else is answered locally and the connection is closed.

Other apps on the device can reach the port, so it holds at most 128 connections at once (more
are closed as they arrive), and closes one that has not sent a whole request head within 60
seconds.

The web view loads `http://127.0.0.1:<local port>/` with the token handed to the page at
document start (the in-memory global `window.__OROCHI_TOKEN__`, only on that origin; the script also
removes an `orochi.token` an older build left in `localStorage`), never in the URL and never on disk. The local
port is `17800 + fnv1a32(name) % 200`, the same rule as the CLI, so a host keeps its web origin and
the web client's stored settings across launches.

Because the client comes from the app, not the daemon, keep the app and the daemon at close
versions: an old daemon may lack an endpoint a newer bundled client calls, and the reverse.

iOS suspends apps in the background and their connections drop. When the app comes back to the
front it reconnects (no prompt) and the web client reconnects its event stream and refetches. A
connection that drops while the app is open is retried with backoff.

## App lock

The app locks with Face ID (Touch ID, or the device passcode as the fallback) when it opens and
when it returns to the foreground after being in the background longer than a timeout. Settings
(the host list) → Require Face ID: Immediately, After 1 minute, After 5 minutes (default), After
15 minutes. There is no Off: the app is remote access to your hosts. The setting is stored in
the app's `UserDefaults` like the host list; an unknown stored value falls back to the default.

The lock screen asks once when it appears and has an Unlock button to try again. While it is
up, and whenever the app is inactive or in the background (the app switcher snapshot), an opaque
cover hides the web view. The web view and the SSH tunnel keep running underneath; locking does
not disconnect. Open sheets are dismissed when it locks. A device with no passcode never gets in:
a blocking screen says "Set a device passcode in Settings to use orochi" with a Try again button
that checks again, and any other failure to authenticate keeps the app locked and shows the
error. The timing rule is `AppLockPolicy` in OrochiKit (a clock that moved backwards locks).

## Device key

The app makes one P-256 key in the Secure Enclave the first time you need it. It cannot be
exported, is not in backups and never leaves the phone; the phone signs with it whenever it is
unlocked, without a Face ID prompt. The simulator has no Secure Enclave and uses a software key
(labelled as such). Deleting the app deletes the key; a new install makes a new one.

Settings → Device key shows the public key (to recognise it) and one button, Copy authorized_keys
line. Paste that line into `~/.ssh/authorized_keys` on every host you use; do not add the bare
public key, which would give the phone a normal shell. The line only lets the key mint its mobile
session and reach the daemon port, with no shell and no other TCP forwards, and must keep
`permitopen=` (without it the key could reach the daemon's Unix socket, which trusts its peers as the host's own user; the daemon refuses `sshd` peers as a second line of defence, but do not rely on it):

```
restrict,port-forwarding,permitopen="127.0.0.1:7878",permitlisten="localhost:1",command="~/.local/bin/orochi session new --client ios --scope mobile" ecdsa-sha2-nistp256 AAAA... orochi-ios
```

Adjust the port and the path to `orochi` for the host. If you pasted a line without
`permitlisten=` (copied from an older app), replace it. See
[Remote forwarding](remote.md#restricted-keys) for what these options do and do not cover.

### What the mobile scope allows

The session is `mobile` scope: the phone can read everything, create tasks, prompt agents,
comment, archive and answer an agent's questions (`AskUserQuestion`: answer or skip), but it
cannot approve a tool permission or get a shell. Every agent it starts or
prompts runs in auto mode (the classifier decides; the phone never approves permissions):
tasks it creates are stored with `permission_mode = "auto"`, a request for another mode is
refused, and prompting a task whose effective mode is not `auto` or `plan` is refused. Prompts
starting with `!` (a shell command in Claude's terminal UI) or with a built-in that edits
permissions or config (`/permissions`, `/hooks`, ...) are refused too. Forced archives,
deleting a branch or a task, rewinding with a file restore (a conversation-only rewind is
fine) and signing the host's `claude` in to an account are refused too: do them from the Mac.
The daemon also refuses (403) the shell, terminal attach, approving or denying a tool permission, repo add/remove/move,
config and rule reloads, shutdown and drain, and the client-session API. The web client hides
those controls for a mobile session and offers only `auto` as a permission mode.

### Session lifetime and revoking

Client sessions live only in the daemon's memory, so a daemon restart ends the phone's session.
The web client then gets a 401 and tells the app (the `orochiReauth` message handler); the app
re-runs the token command over the existing SSH connection (reconnecting first if it dropped),
hands the page the new token and reloads it. If that fails, the usual connection error screen
shows. To cut the phone off on the host, run `orochi session revoke ios` (open event streams
close at once); the phone can sign in again as long as its key is in `authorized_keys`, so
remove the key line as well to lock it out for good.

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
back to the host list (`window.__orochiHost.app` is `"ios"`). The web view runs edge to edge with no native bar; on iOS the web top bar starts with a host button (the profile name) that does the same. A native banner appears over it only while the tunnel is reconnecting or has failed.

## Demo mode

"Try the demo" runs the bundled web client against its built-in mock backend, with no host. It is
for trying the app, App Review and simulator work.

## Notifications

The daemon pushes through [ntfy](https://ntfy.sh) ([notifications](api-m3.md)); the phone can open
the right task from a tap.

1. Install the ntfy iOS app and subscribe to the host's topic.
2. On that host, set `[notifications] web_base_url = "orochi://<profile>"`, where `<profile>` is the
   host's name as you named it in the iOS app (Hosts list). Restart the daemon.
3. A push's click URL is then `orochi://<profile>/#/task/<id>` (or `#/pr/...`, `#/inbox`). Tapping
   it opens Orochi on that host and route: an already open host just navigates; otherwise the app
   connects first (including the host key prompt) and goes to the route once the page has loaded.
   An unknown profile name shows the host list with "No host named ...". `orochi://demo/#/...`
   opens the demo at a route.

Only routes of the form `#/` plus letters, digits and `/ - _ . %` are followed; anything else opens
the host's root. `orochi://open?profile=<name>&route=<url-encoded #/...>` is the same link in
query form.

This replaces the http link for that host: desktop ntfy clients would then try `orochi://` too, so
use a separate topic or `web_base_url` per device if you also want clicks on a desktop. Quiet
hours, per-event settings and the rest of the notification config apply unchanged.

## Building

Needs Xcode (26 or later) and the web client built once (`make web`; the build copies `web/dist`
into the app).

```sh
make web
open apps/ios/Orochi.xcodeproj
make ios        # unsigned simulator build from the command line, no Local.xcconfig needed
```

To install on a phone, copy `apps/ios/Config/Local.xcconfig.example` to `Local.xcconfig`
(git-ignored) and set your team and a bundle id you own. Signing is automatic. `apps/ios/OrochiKit`
(the SSH tunnel, device key and demo server) also builds and tests on macOS:

```sh
cd apps/ios/OrochiKit && swift test
```

### On your own phone without a paid account

A free Apple ID works for running the app on your own phone from Xcode:

1. Xcode → Settings → Accounts → add your Apple ID. It gets a free Personal Team.
2. In `Local.xcconfig`, set `DEVELOPMENT_TEAM` to that team's id (shown in the Team menu on the
   Orochi target's Signing & Capabilities tab) and use a bundle id you will not want later for
   TestFlight, for example `<yours>.orochi.dev`. A bundle id registered by the free team stays
   with that team.
3. On the phone, turn on Settings → Privacy & Security → Developer Mode. Connect it, pick it as
   the run destination and press Run. The first time, trust the developer certificate under
   Settings → General → VPN & Device Management.

The signature lasts 7 days; after that the app does not launch until you install it again.
Reinstalling over it keeps the device key, so the `authorized_keys` lines stay valid. There is no
TestFlight on a free team, and at most 3 such apps per device.

Xcode must be at least as new as the phone's iOS (an iOS 27 phone needs Xcode 27); with an older
Xcode the build stops at "The developer disk image could not be mounted".

### Installing from the command line

```sh
make install-ios-app    # build web and the app, install it on your paired iPhone and open it
```

`apps/ios/scripts/install-device.sh` finds the phone with `devicectl` at run time: after the first
cable connection, pairing and Developer Mode, it installs over Wi-Fi whenever the phone is unlocked
and on the same network as the Mac (not over a VPN). With several paired phones, pick one by name
or UDID with `OROCHI_IOS_DEVICE`, in the environment or in `Local.xcconfig`. Nothing about the
phone goes into the repo (the device list is written to the git-ignored `target/ios/`).
`--no-launch` installs without opening the app.

Versions live in `apps/ios/Config/Base.xcconfig`: `MARKETING_VERSION` (0.1.0, bump by hand per
release) and `CURRENT_PROJECT_VERSION` (the build number). The archive script overrides the build
number with `git rev-list --count HEAD`, which only grows on the linear `main`, so every upload is
unique. Archive from a commit on `main`.

## Releasing (TestFlight)

One-time setup:

1. Join the paid Apple Developer Program ($99/year) and sign in to Xcode (Settings → Accounts).
2. Pick a reverse-DNS bundle id you own. Register it (developer.apple.com → Identifiers → App IDs;
   automatic signing also registers it on first archive).
3. Create the app record: App Store Connect → Apps → + → New App, platform iOS, the same bundle id,
   any unused name, SKU of your choice.
4. `cp apps/ios/Config/Local.xcconfig.example apps/ios/Config/Local.xcconfig` and set
   `DEVELOPMENT_TEAM` and `PRODUCT_BUNDLE_IDENTIFIER`.

Each release:

```sh
make ios-upload     # builds web, archives (Release), exports and uploads to App Store Connect
make ios-archive    # the same without uploading; the .ipa lands in target/ios/export-<build>/
```

The script checks `Local.xcconfig`, uses automatic signing with `-allowProvisioningUpdates` (Xcode
creates the certificate and profiles; sign-in must be done in Xcode first) and writes its
`ExportOptions.plist` (`app-store-connect`, destination `upload` or `export`) under `target/ios/`.
If `xcode-select` points at the Command Line Tools it uses `/Applications/Xcode.app`.

After the upload, processing takes a few minutes. Then:

1. App Store Connect → the app → TestFlight → Internal Testing → create a group, add yourself
   (an App Store Connect user with a role on the account) and enable the build. Internal builds
   need no beta review.
2. Install TestFlight from the App Store on the phone and open the invitation.
3. Builds expire 90 days after upload; upload a new one before then.

Later, for a public link or external testers: the first external build goes through beta app review.
Give the reviewers the demo mode (Try the demo, needs no host), fill in the test information, and
provide a privacy policy URL ([ios-privacy.md](ios-privacy.md), hosted somewhere public).

### Export compliance

App Store Connect asks about encryption for each build. The app is not marked in `Info.plist`
(`ITSAppUsesNonExemptEncryption` is deliberately unset), so you answer the questionnaire yourself.
The app uses encryption only for SSH (swift-nio-ssh and CryptoKit/swift-crypto, with standard
algorithms: ECDSA P-256, Curve25519, AES, SHA-2) and for no proprietary or non-standard
cryptography. Standard, publicly specified encryption used for authentication and secure
transport is generally treated as exempt (the "uses encryption, but exempt" answers). The
questionnaire also asks separately about distribution in France. This is the project's
reading, not legal advice: the answer and any filing are yours. Once you are sure, you can set
`ITSAppUsesNonExemptEncryption = NO` (`INFOPLIST_KEY_ITSAppUsesNonExemptEncryption`) to skip the
prompt on later builds.

### Privacy manifest

`apps/ios/Orochi/PrivacyInfo.xcprivacy` declares no tracking and no collected data, and one
required-reason API: UserDefaults (`CA92.1`, the host list and last host, read and written by the
app itself). swift-nio and swift-crypto ship their own manifests (bundled in the app) for the
file-timestamp APIs they call.
