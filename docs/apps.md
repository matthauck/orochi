# Orochi as an app

Keep the daemon running (`orochi service install` makes it start at login) so an app window always has something to talk to.

## Installable web app

The web UI is installable, so it gets its own window, Dock icon and Cmd-Tab entry:

- **Chrome / Edge / Brave:** open the UI (`orochi open`), then the install icon at the right of the address bar (or menu > Cast, save and share > Install page as app). Launch it from the Dock or Spotlight afterwards; the token is remembered.
- **Safari (macOS 14+):** File > Add to Dock while the UI is open.
- **No install:** `orochi open --app` opens a chromeless app window of Chrome/Edge/Brave each time (falls back to your normal browser).

## Mac app

A native wrapper (one WKWebView window, no Electron) so links open in your default browser instead of the app browser:

```sh
make mac-app           # builds target/Orochi.app (ad-hoc signed; needs the Xcode command line tools)
make install-mac-app   # copies it to ~/Applications
```

On launch it finds `orochi` (`~/.local/bin`, Homebrew, `~/.cargo/bin`, or your login shell's PATH) and runs `orochi open --print-url` for the URL and token; while the daemon is down it shows a retry page and retries every few seconds. For a remote daemon use the menu orochi > Server URL... (stored in the app's preferences; paste the full URL incl. `?token=...`, empty goes back to local). Links to other origins and `target=_blank` open in the default browser. Desktop notifications work via a native bridge (macOS asks for permission when you turn the toggle on; clicking one opens the matching task), including over plain http. Cmd-W hides the window (Dock click reopens), Cmd-R reloads, Cmd-[ / Cmd-] go back/forward; only cmd shortcuts are claimed, so the web app's keys still work.
