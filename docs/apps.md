# Orochi as an app

Keep the daemon running (`orochi service install` makes it start at login) so an app window always has something to talk to.

## Mac app

A native wrapper (one WKWebView window, no Electron) so links open in your default browser instead of the app browser:

```sh
make mac-app           # builds target/Orochi.app (ad-hoc signed; needs the Xcode command line tools)
make install-mac-app   # copies it to ~/Applications
```

On launch it finds `orochi` (`~/.local/bin`, Homebrew, `~/.cargo/bin`, or your login shell's PATH) and opens one window per profile ([remote daemons over SSH](remote.md)): at launch the profile you used last (the one whose window was last focused, remembered in the app's defaults), or the default profile when that one is gone, the others from the Window menu (Cmd-1..9) or the palette's "Switch to profile". Each window runs `orochi profile connect <name> --json` for the URL and token (an SSH profile's tunnel comes up on the way) and hands the token to the page directly, never in the URL. A client session token dies when the daemon restarts: on a 401 the page asks the app (the `orochiReauth` message handler), which re-runs `orochi profile connect <name> --json` (every connect mints a fresh session as client `mac@<host>`; nothing is cached on disk) and reloads the page. The token reaches the page as the in-memory global `window.__OROCHI_TOKEN__`, never `localStorage`. While the daemon is down it shows a retry page and retries every few seconds. orochi > Edit Profiles... (Cmd-,) opens `profiles.toml` and orochi > Edit Config... opens this machine's `config.toml`, in `$EDITOR` (as your login shell sets it) in a new Ghostty window, or Terminal without Ghostty; without `$EDITOR`, in the file's default app; after editing the config in a terminal editor the app runs `orochi --profile local config reload` (the window stays open when that fails or needs a restart). The palette has both as "Edit profiles…" and, on the `local` profile, "Edit config…". Links to other origins and `target=_blank` open in the default browser (`file:` links are only revealed in Finder, never opened; other apps' schemes ask first). App Transport Security allows plain http only to loopback, `.local` and unqualified hosts (`NSAllowsLocalNetworking`): an `http://` `url` profile to any other host needs https or an SSH tunnel. Desktop notifications work via a native bridge (macOS asks for permission when you turn the toggle on; clicking one opens the matching task), including over plain http. Cmd-W hides the window (Dock click reopens), Cmd-R reloads, Cmd-[ / Cmd-] go back/forward; only cmd shortcuts are claimed, so the web app's keys still work.
