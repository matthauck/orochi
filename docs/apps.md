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

On launch it finds `orochi` (`~/.local/bin`, Homebrew, `~/.cargo/bin`, or your login shell's PATH) and opens one window per profile ([remote daemons over SSH](remote.md)): at launch the profile you used last (the one whose window was last focused, remembered in the app's defaults), or the default profile when that one is gone, the others from the Window menu (Cmd-1..9) or the palette's "Switch to profile". Each window runs `orochi profile connect <name> --json` for the URL and token (an SSH profile's tunnel comes up on the way) and hands the token to the page directly, never in the URL; while the daemon is down it shows a retry page and retries every few seconds. orochi > Edit Profiles... (Cmd-,) opens `profiles.toml`. Links to other origins and `target=_blank` open in the default browser. Desktop notifications work via a native bridge (macOS asks for permission when you turn the toggle on; clicking one opens the matching task), including over plain http. Cmd-W hides the window (Dock click reopens), Cmd-R reloads, Cmd-[ / Cmd-] go back/forward; only cmd shortcuts are claimed, so the web app's keys still work.
