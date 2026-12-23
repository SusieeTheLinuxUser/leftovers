# Why it is the way it is

Dated notes that still explain something. Not a changelog: git, PRs and the GitHub releases have that.

## 2026-11-08: a Rust binary inside the package

The helper was a Python script (`limits.py`) and was ported to Rust with the same JSON and cache. Comments in `src/lib.rs` that mention Python explain such details.

A `.plasmoid` can't compile anything, and store users are on every distro. The options were:

- **A static x86_64 musl binary inside the package, built by CI (picked).** It installs like before, needs no Python and no compiler, and other CPUs get a clear message on the card.
- A binary on GitHub releases, fetched by an install script. Store installs never run such a script.
- The binary plus the Python script as a fallback. Two implementations to keep in step, and still Python.

Tested back then: the executable bit survives `kpackagetool6` and store installs. A binary for another CPU, run without a shell, never gives the widget any reply; that is why the command ends in ` || exit`.

## 2026-12-02: "Grok" became "Grok Build"

Old configs and caches still say "Grok". That is why the helper, `main.qml` and `configGeneral.qml` translate it.

## 2026-12-07: egui for the Windows tray

- **egui/eframe on wgpu plus `tray-icon` (picked).** wgpu falls back to DirectX's software renderer on PCs without a graphics driver.
- Slint: its royalty-free license wants an attribution badge, and it has no tray icon either.
- Raw Win32: the lightest, but everything drawn by hand and no way to macOS.

## 2026-12-10: dropped bars

- Mistral's plan label (`/v1/billing/subscription`) is no longer fetched. Only the two budgets are shown.
- Grok took Cursor's monthly plan for Grok Build usage. Since then a Cursor reading counts only with a 6–8 day cycle.

## 2026-12-22: Claude's 4 and 3 minutes

The rate limit was worked out from T3 Code's request log, the Claude CLI's `cachedUsageUtilization` and our cache. The model gets 236 of that evening's 256 answers right.

Simulated with T3 Code running, this is how often old numbers show:

| Setup | Old numbers |
|---|---|
| Reuse for 4 min, pause for 3 min, early retry (picked) | 8% |
| Same, with a pause that grows to 10 min | 13% |
| Same, without the early retry | 22% |
| Before the change | 28% (54–71% when the widget's timer sits right behind T3 Code's) |
