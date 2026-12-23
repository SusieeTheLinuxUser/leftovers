# The Windows tray app

`tray/`, workspace member `leftovers-tray`, egui/eframe plus `tray-icon`. CI's `windows` job is the only Windows machine agents have: it runs clippy, the tests, a release build and a run without logins, and puts screenshots of the popup, Settings, About and the pin tip into the `tray-popup` artifact.

## Working on it from Linux

- `cargo run -p leftovers-tray` opens the popup (there is no tray icon on Linux, and closing it quits). It opens a window and reads the real accounts, so agents don't run it on the user's desktop.
- `LEFTOVERS_TRAY_DEMO=<file.json>` shows that file instead of fetching. `LEFTOVERS_TRAY_DEMO_VIEW` picks `settings`, `about` or `pin` instead of the popup.
- `tray/src/logic.rs` is a port of `pace.js`, `bestpick.js`, `names.js`, `order.js` and parts of `main.qml`. Its tests mirror `tests/*.qml`. Change both together.

## Files

- `main.rs`: one process, one window with several views (popup, Settings, About, pin tip, updates), the refresh thread, the tray icon.
- `config.rs`: `~/.config/leftovers/tray.json`, the tooltip (Windows allows 127 characters), popup placement.
- `settings.rs`: the Settings window's draft. Save merges only what the user changed into the file as it is on disk now, so hand edits survive.
- `autostart.rs`: "Start with Windows", a `Run` value under HKCU, set through `reg.exe`. On start an enabled value is pointed at the exe that is running, so a moved exe keeps working.
- `update.rs`: "Check for updates…". `win.rs`: the few Win32 calls, declared by hand.

## Behavior that is easy to break

- **Hidden window:** the window starts hidden. eframe calls `App::logic` for hidden windows, and that is where messages are handled. Background threads must call `request_repaint()`.
- **One tray per login session:** the named event `Local\LeftoversTray`. A second launch signals the first one and exits. When an elevated copy owns the event, `CreateEventW` is denied and the launch signals it through `OpenEventW(EVENT_MODIFY_STATE)`. If that is denied too, it runs unguarded.
- **Popup and clicks:** it hides on focus loss or Escape. A tray click within 400 ms of that must not reopen it. Windows sends a double-click as DOWN, UP, DBLCLK, UP; the last UP's click is dropped, so a double-click ends with the popup open.
- **Placement** mixes physical pixels and points. Monitors left of or above the main one have negative coordinates and their own scale, and edges are half-open. Convert with `to_command_points`. Ctrl+= zoom is off because it breaks this maths. The popup is placed before it is shown, or it flashes at its old spot.
- **A broken `tray.json`** is never overwritten with defaults, and the pin tip isn't shown then, because it could not be closed.
- **Refreshing:** also checked against the wall clock, so a refresh that came due during sleep runs within 30 s of waking. A "Refresh now" or a Settings save during a fetch starts another fetch right after it. Both pass `live`. Offline and `next_ask` work as in the widget.
- **Start failures** show an error box, because there is no console.

## Updates

- Manual only. It takes the newest `win-v*` release that isn't a draft, compares versions like semver (`alpha.2` < `alpha.10`), checks the SHA-256 against the release's `SHA256SUMS`, swaps the exe and restarts. The old exe is kept as `leftovers-tray.old.exe` until the new one is up.
- Downloads and every redirect must be HTTPS on exactly github.com, objects.githubusercontent.com or release-assets.githubusercontent.com. Don't loosen this to subdomains: api, gist and raw serve other people's files.
- The release needs the bare exe and `SHA256SUMS` next to the zip, or the updater refuses to install.

## Paths and programs

- `home()` is always the user profile on Windows, never `HOME`: MSYS2 and Cygwin set that to somewhere else, while the CLIs keep their logins in the profile.
- `normpath()` turns `\` into `/` on Windows only, so the same dir isn't listed twice.
- Some CLIs use other places there: Kiro in `%LOCALAPPDATA%\Kiro-Cli` or `%APPDATA%\kiro-cli`, Hermes in `%LOCALAPPDATA%\hermes`, Cursor in `%APPDATA%\Cursor`, and Vibe's key in the Credential Manager.
- HTTPS uses the Windows certificate store. Antivirus programs that scan HTTPS install their own root there, and bundled roots would fail every request.
- Start `explorer.exe`, `reg.exe` and `taskkill.exe` by their full `%SystemRoot%` path.
- npm `.cmd` shims such as `fx.cmd` aren't found, so fx says "fx CLI not found".
- The cache has no 0600 mode there. The profile dir is already private.
