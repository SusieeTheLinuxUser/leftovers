//! `leftovers-tray`: a tray icon whose tooltip is the best-pick line. A left click opens a small
//! popup with the Plasma widget's bars, pace markers and best pick; a right click opens the menu
//! (Refresh now, Settings…, Start with Windows, About, Open on GitHub, Check for updates…, Quit).
//! Built for Windows (macOS later); on Linux there is no tray, so the popup just opens (handy
//! for development).
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText, Sense, Ui, ViewportCommand, WindowLevel};
use leftovers_tray::settings::Draft;
use leftovers_tray::{config, logic, update};
use serde_json::Value;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WIDTH: f32 = 360.0;
/// Below this % left a bar turns red and gets " !" (the widget's default "Warn below").
const WARN_LEFT: f64 = 30.0;
const URL: &str = "https://github.com/SusieeTheLinuxUser/leftovers";
/// The value name under HKCU\…\Run for "Start with Windows".
#[cfg(windows)]
const RUN_NAME: &str = "Leftovers";

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))] // the menu items are tray-only
enum Msg {
    Data(Vec<Value>),
    /// The fetch panicked: keep the rows already shown and say the refresh failed.
    Failed,
    /// 30 s timer: recompute the tooltip from the stored rows (its countdown moves on), even
    /// while the popup is hidden. No provider request.
    Tick,
    /// Show or hide the popup; the click position in physical pixels, when there is one.
    Toggle(Option<(f64, f64)>),
    /// A double-click on the tray icon. Windows sends it after the two single Clicks, which
    /// toggled the popup twice already, so it must end with the popup open, not closed.
    DblClick(Option<(f64, f64)>),
    /// The exe was launched again: show the popup (or bring an open dialog to the front).
    #[cfg(windows)]
    Show,
    Settings,
    About,
    /// The repo in the system's default browser.
    OpenGitHub,
    /// The tray's "Check for updates…": check GitHub once, off the UI thread.
    CheckUpdates,
    /// The release check came back, tagged with the request generation: only the latest
    /// check's result may update the dialog (a slow earlier check must not overwrite it).
    UpdateCheckDone(u64, update::Check),
    /// Windows only: the verified new exe is in place and started; quit so only it runs.
    #[cfg(windows)]
    UpdateInstalled,
    /// Windows only: the install was refused or rolled back; (plain message, release page).
    #[cfg(windows)]
    UpdateInstallFailed(String, String),
    PinTip,
    #[cfg(windows)]
    Autostart,
    Refresh,
    Quit,
}

/// What the one window shows: the popup, or one of the small dialogs.
enum View {
    Panel,
    Settings(Draft),
    About,
    Update(UpdateState),
    PinTip,
}

/// The "Check for updates…" dialog's state.
enum UpdateState {
    Checking,
    #[cfg_attr(not(windows), allow(dead_code))] // the install itself is Windows-only
    Downloading(Box<update::Release>),
    Done(update::Check),
    /// The install was refused or rolled back: a plain message plus the release page link.
    #[cfg_attr(not(windows), allow(dead_code))]
    Failed { msg: String, page: String },
}

/// A button the dialogs' UI code reports back, handled once the frame is drawn.
enum Act {
    Close,
    Save,
    Open(String),
    PinTip,
    /// Windows only: download, verify and swap in the offered release, then restart.
    #[cfg(windows)]
    Install,
}

fn main() -> eframe::Result {
    // One tray per login session: a second launch (a double-click while Start with Windows
    // already ran it) asks the running one to open its popup and exits, instead of adding a
    // second icon that doubles every provider request.
    #[cfg(windows)]
    let Some(instance) = claim_instance() else {
        repoint_autostart(); // a moved copy started while the old one runs still takes over
        return Ok(());
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Leftovers")
            .with_inner_size([WIDTH, 200.0])
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(false),
        ..Default::default()
    };
    let result = eframe::run_native(
        "leftovers-tray",
        options,
        Box::new(move |cc| {
            symbol_fonts(&cc.egui_ctx);
            Ok(Box::new(App::new(
                &cc.egui_ctx,
                #[cfg(windows)]
                instance,
            )))
        }),
    );
    // No console on Windows: without this, a start that fails (e.g. no usable graphics adapter)
    // would just never show an icon.
    #[cfg(windows)]
    if let Err(e) = &result {
        // A post-install replacement that couldn't start: put the old exe back and run it,
        // so the user isn't left without a tray (and without the backup).
        leftovers_tray::update::restore_old_and_relaunch();
        leftovers_tray::win::error_box("Leftovers couldn't start", &e.to_string());
    }
    result
}

/// The single-instance event. A launch marked `LEFTOVERS_TRAY_UPDATING` (started by the old exe
/// during an install) retries briefly: the old process is still exiting when it starts.
#[cfg(windows)]
fn claim_instance() -> Option<leftovers_tray::win::Instance> {
    let mut left = if std::env::var_os("LEFTOVERS_TRAY_UPDATING").is_some() { 50 } else { 1 };
    loop {
        if let Some(i) = leftovers_tray::win::claim(r"Local\LeftoversTray") {
            return Some(i);
        }
        left -= 1;
        if left == 0 {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200)); // 50 × 200 ms = 10 s
    }
}

/// The exe may have moved since "Start with Windows" was ticked: point an enabled Run value at
/// this exe again (a value Startup Apps disabled stays as it is).
#[cfg(windows)]
fn repoint_autostart() {
    if leftovers_tray::autostart::enabled(RUN_NAME) {
        if let Ok(exe) = std::env::current_exe() {
            leftovers_tray::autostart::set(RUN_NAME, &exe.display().to_string(), true);
        }
    }
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// UI points -> physical pixels: egui rects are in points, winit monitor bounds in pixels.
fn to_physical(p: egui::Pos2, ppp: f32) -> egui::Pos2 {
    egui::pos2(p.x * ppp, p.y * ppp)
}

/// egui's default Proportional chain is just Ubuntu-Light, which has no ↑ ↓ ↻ ⚠ 🎟 — they
/// drew as empty boxes on Windows. The bundled emoji fonts (egui's `monochrome_emoji_fonts`
/// feature) cover ⚠ 🎟 ↻; Hack has the arrows, so it goes right after Ubuntu-Light: text
/// stays Ubuntu, only the missing glyphs fall through to it.
fn symbol_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        if !family.iter().any(|f| f == "Hack") {
            family.insert(family.len().min(1), "Hack".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

/// The monitor holding `point_px` (physical pixels): its scale factor and its rect (x, y, w, h)
/// in screen points, falling back to egui's `monitor_size` at the origin with `fallback_scale`.
/// Monitors left of or above the primary sit at negative coordinates, so the popup's clamping
/// has to be relative to the rect, not to 0. Half-open (pixels run 0..w-1): a monitor
/// ending where the next one starts never claims that one's first pixel, e.g. the primary's (0, 0).
fn monitor_at(
    app_frame: &eframe::Frame,
    point_px: egui::Pos2,
    fallback_size: Option<egui::Vec2>,
    fallback_scale: f64,
) -> (f64, Option<(f32, f32, f32, f32)>) {
    if let Some(w) = app_frame.winit_window() {
        for m in w.available_monitors() {
            let p = m.position(); // physical pixels
            let s = m.size();
            if point_px.x >= p.x as f32
                && point_px.x < (p.x + s.width as i32) as f32
                && point_px.y >= p.y as f32
                && point_px.y < (p.y + s.height as i32) as f32
            {
                let scale = m.scale_factor();
                let pl = p.to_logical::<f64>(scale);
                let sl = s.to_logical::<f64>(scale);
                return (
                    scale,
                    Some((pl.x as f32, pl.y as f32, sl.width as f32, sl.height as f32)),
                );
            }
        }
    }
    (fallback_scale, fallback_size.map(|m| (0.0, 0.0, m.x, m.y)))
}

/// A URL or `ms-settings:` page in the system's default handler.
fn open(target: &str) {
    let cmd = if cfg!(windows) {
        explorer_exe()
    } else if cfg!(target_os = "macos") {
        "open".to_string()
    } else {
        "xdg-open".to_string()
    };
    let _ = std::process::Command::new(cmd).arg(target).spawn();
}

/// `%SystemRoot%\explorer.exe`. A bare `explorer.exe` would let Windows search the tray's own
/// folder first, so an `explorer.exe` dropped next to it (e.g. in Downloads) would run instead.
fn explorer_exe() -> String {
    format!("{}\\explorer.exe", std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
}

/// Auto-show the pin tip only when tray.json is missing or parses: with a broken file the tip
/// could never be closed (its close path needs `load_checked()` to save the dismissal), so it
/// must not come up on every start.
fn pin_tip_file_ok(path: &std::path::Path) -> bool {
    config::load_checked_from(path).is_ok()
}

/// Fetches every `refresh_minutes`, or at once on `Msg::Refresh` and after Settings are saved (then
/// Claude is asked even right after its last read).
/// `LEFTOVERS_TRAY_DEMO=<file.json>` shows that file instead of fetching and, once it is loaded,
/// opens the popup, or the dialog `LEFTOVERS_TRAY_DEMO_VIEW` names (settings, about, pin): CI's
/// screenshot check.
fn refresher(tx: Sender<Msg>, wake: Receiver<()>, ctx: egui::Context) {
    let demo = std::env::var_os("LEFTOVERS_TRAY_DEMO");
    let mut first = true;
    let mut live = false;
    loop {
        let cfg = config::load();
        let data: Option<Value> = match &demo {
            Some(file) => Some(
                std::fs::read_to_string(file)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default(),
            ),
            None => {
                let skip = cfg.hidden.into_iter().collect();
                // report() turns a provider's panic into its error row; this catches the rest
                // (the cache code), so the refresher thread survives to try again next time
                std::panic::catch_unwind(|| leftovers::report(&skip, live)).ok()
            }
        };
        let mut offline = false;
        let mut next_ask = None;
        let msg = match data {
            Some(v) => {
                let rows = v["providers"].as_array().cloned().unwrap_or_default();
                offline = logic::offline(&rows);
                next_ask = logic::next_ask(&rows);
                Msg::Data(rows)
            }
            None => Msg::Failed,
        };
        if tx.send(msg).is_err() {
            return;
        }
        // Queued "Refresh now" clicks collapse into the next fetch, not one full round each
        // against every provider API. A wake that arrived during the fetch (e.g. a Settings
        // save wrote a new config) is recorded, not just drained: the loop then fetches again
        // at once with the reloaded config instead of waiting a full interval.
        let mut requested = false;
        while wake.try_recv().is_ok() {
            requested = true;
        }
        live = requested;
        if demo.is_some() && std::mem::take(&mut first) {
            let view = std::env::var("LEFTOVERS_TRAY_DEMO_VIEW").unwrap_or_default();
            let _ = tx.send(match view.as_str() {
                "settings" => Msg::Settings,
                "about" => Msg::About,
                "pin" => Msg::PinTip,
                _ => Msg::Toggle(None),
            });
        }
        ctx.request_repaint();
        if requested {
            continue; // a wake arrived during the fetch: reload the config and fetch again now
        }
        // offline, nothing reaches a provider: look again soon instead of waiting out the interval
        let mut period = Duration::from_secs(if offline { 60 } else { cfg.refresh_minutes * 60 });
        // a rate-limited Claude account says when it may be asked again: don't wait longer than that
        // (2 s more: accounts refused in one refresh are a second or so apart)
        if let Some(at) = next_ask {
            period = period.min(Duration::from_secs_f64((at - now()).max(0.0) + 2.0));
        }
        // Whether Instant counts time spent asleep depends on the OS; the wall clock does, so a
        // refresh that came due during a sleep runs at the next 30 s check after resuming.
        let (deadline, wall_deadline) = (Instant::now() + period, SystemTime::now() + period);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || SystemTime::now() >= wall_deadline {
                break; // time for the next fetch
            }
            match wake.recv_timeout(remaining.min(Duration::from_secs(30))) {
                // Refresh now / settings saved: fetch at once
                Ok(()) => {
                    live = true;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if tx.send(Msg::Tick).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

struct App {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Sender<()>,
    providers: Vec<Value>,
    loaded: bool,
    /// The last refresh panicked; the rows are from the one before.
    failed: bool,
    cfg: config::Config,
    view: View,
    visible: bool,
    /// Got focus since it was shown: losing it again hides the popup.
    focused_once: bool,
    /// When focus loss hid it: the tray click that caused that loss must not reopen it.
    hidden_at: Option<Instant>,
    /// Where the popup goes, in physical pixels (None: the monitor's bottom-right corner).
    anchor: Option<egui::Pos2>,
    /// The content size the popup was last fitted to, so logic() can place it before showing.
    last_size: egui::Vec2,
    /// A dialog is centred once when it opens, then stays where the user drags it.
    placed: bool,
    save_error: Option<String>,
    /// An install worker is running (Windows). Kept outside `View`: a second "Check for
    /// updates…" must not replace the Downloading state and let a second installer start —
    /// both would share `leftovers-tray.new.exe`.
    #[cfg_attr(not(windows), allow(dead_code))]
    installing: bool,
    /// Generation of the latest "Check for updates…" request; results from older ones are stale.
    check_gen: u64,
    /// Without a tray icon nothing could reopen the popup, so hiding it quits instead.
    has_tray: bool,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<tray::Tray>,
}

impl App {
    fn new(ctx: &egui::Context, #[cfg(windows)] instance: leftovers_tray::win::Instance) -> Self {
        // Ctrl+= must not zoom the window: place() computes with the unzoomed size, so a zoomed
        // one would push the popup over the taskbar.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        // The app is up, so an install's backup exe (leftovers-tray.old.exe) can go now; before
        // this point a failed start must still be able to restore it (see main).
        #[cfg(windows)]
        leftovers_tray::update::remove_old_exe();
        let (tx, rx) = mpsc::channel();
        let (wake, wake_rx) = mpsc::channel();
        {
            let (tx, ctx) = (tx.clone(), ctx.clone());
            std::thread::spawn(move || refresher(tx, wake_rx, ctx));
        }
        // Another launch of the exe: open the popup here instead.
        #[cfg(windows)]
        {
            let (tx, ctx) = (tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                while instance.wait() && tx.send(Msg::Show).is_ok() {
                    ctx.request_repaint();
                }
            });
        }
        #[cfg(any(windows, target_os = "macos"))]
        let tray = tray::Tray::new(tx.clone(), ctx.clone());
        #[cfg(any(windows, target_os = "macos"))]
        let has_tray = tray.is_some();
        #[cfg(not(any(windows, target_os = "macos")))]
        let has_tray = false;
        #[cfg(windows)]
        if has_tray {
            repoint_autostart();
        }
        let cfg = config::load();
        let demo = std::env::var_os("LEFTOVERS_TRAY_DEMO").is_some(); // the refresher opens it
        if !has_tray && !demo {
            let _ = tx.send(Msg::Toggle(None)); // no tray to click: just show it
        } else if cfg!(windows) && has_tray && !demo && !cfg.pin_tip_dismissed && pin_tip_file_ok(&config::path()) {
            let _ = tx.send(Msg::PinTip); // first run: new tray icons hide under ^
        }
        Self {
            tx,
            rx,
            wake,
            providers: vec![],
            loaded: false,
            failed: false,
            cfg,
            view: View::Panel,
            visible: false,
            focused_once: false,
            hidden_at: None,
            anchor: None,
            last_size: egui::vec2(WIDTH, 200.0),
            placed: false,
            save_error: None,
            installing: false,
            check_gen: 0,
            has_tray,
            #[cfg(any(windows, target_os = "macos"))]
            tray,
        }
    }

    fn set_visible(&mut self, ctx: &egui::Context, show: bool) {
        if !show && !self.has_tray {
            self.quit();
        }
        self.visible = show;
        self.focused_once = false;
        ctx.send_viewport_cmd(ViewportCommand::Visible(show));
        if show {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    /// The popup's OuterPosition command (points in the current window's ppp) for the current
    /// anchor and a content `size`. Shared by ui() (after the content is drawn) and logic()
    /// (before the popup is shown, with the last known size, so it doesn't flash at its old spot).
    fn panel_pos(
        &self,
        app_frame: &eframe::Frame,
        size: egui::Vec2,
        monitor: Option<egui::Vec2>,
        cur_ppp: f32,
    ) -> Option<egui::Pos2> {
        // The anchor is in physical pixels: convert it with the scale of the monitor that holds
        // the icon, not the one the hidden window last sat on. No click (a second launch, the
        // demo): the primary monitor, whose origin is (0, 0).
        let p = self.anchor.unwrap_or(egui::Pos2::ZERO);
        let (target_scale, mrect) = monitor_at(app_frame, p, monitor, f64::from(cur_ppp));
        let s = target_scale as f32;
        // the work area (monitor minus taskbar), physical too: same scale
        #[cfg(windows)]
        let work = leftovers_tray::win::work_area(p.x as i32, p.y as i32)
            .map(|(x, y, w, h)| (x as f32 / s, y as f32 / s, w as f32 / s, h as f32 / s));
        #[cfg(not(windows))]
        let work: Option<config::Rect> = None;
        let click = match self.anchor {
            Some(p) => egui::pos2(p.x / s, p.y / s),
            // its bottom-right corner, inside the work area so the taskbar stays clear
            None => work.or(mrect).map_or(egui::pos2(8.0, 8.0), |(x, y, w, h)| {
                egui::pos2(x + w - 1.0, y + h - 1.0)
            }),
        };
        let (x, y) = config::place((click.x, click.y), (size.x, size.y), mrect, work);
        // egui-winit multiplies OuterPosition by the CURRENT window's ppp to get physical
        // pixels, so hand it command points in that scale, not the target monitor's
        let cmd = config::to_command_points((x, y), target_scale, cur_ppp);
        Some(egui::pos2(cmd.0, cmd.1))
    }

    /// Switch the window to `view`: the popup is borderless and on top, a dialog is a normal window.
    fn show(&mut self, ctx: &egui::Context, app_frame: &eframe::Frame, view: View) {
        let (title, dialog) = match view {
            View::Panel => ("Leftovers", false),
            View::Settings(_) => ("Leftovers settings", true),
            View::About => ("About Leftovers", true),
            View::Update(_) => ("Check for updates", true),
            View::PinTip => ("Keep Leftovers visible", true),
        };
        ctx.send_viewport_cmd(ViewportCommand::Title(title.into()));
        ctx.send_viewport_cmd(ViewportCommand::Decorations(dialog));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if dialog {
            WindowLevel::Normal
        } else {
            WindowLevel::AlwaysOnTop
        }));
        // Place the popup before it becomes visible (with the last known size), so it doesn't
        // flash at its old position for a frame before ui() moves it.
        if matches!(view, View::Panel) {
            let monitor = ctx.input(|i| i.viewport().monitor_size);
            if let Some(pos) = self.panel_pos(app_frame, self.last_size, monitor, ctx.pixels_per_point()) {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
            }
        }
        self.view = view;
        self.placed = false;
        self.save_error = None;
        self.set_visible(ctx, true);
    }

    /// The tray tooltip from the stored rows, recomputed with the current time. Called on new
    /// data and on the 30 s tick, so its "resets in …" countdown moves on even while hidden.
    #[cfg(any(windows, target_os = "macos"))]
    fn refresh_tooltip(&self) {
        // A timer tick or settings change can arrive before the first reply.
        if !self.loaded {
            return;
        }
        if let Some(t) = &self.tray {
            // like the widget: no recommendation from rows a failed refresh left behind
            let line = logic::tooltip_line(
                &self.providers,
                &self.cfg.names,
                &self.cfg.order,
                self.failed,
                now(),
            );
            t.set_tooltip(&config::tooltip(line));
        }
    }

    /// Hide the window. Closing the pin tip in any way counts as "Got it" — unless saving the
    /// dismissal fails (e.g. tray.json exists but can't be read): then the window stays on the
    /// pin tip and shows the error, and the file is never overwritten with defaults.
    fn close(&mut self, ctx: &egui::Context) {
        if matches!(self.view, View::PinTip) {
            let dismissal = config::load_checked().and_then(|mut cfg| {
                cfg.pin_tip_dismissed = true;
                config::save(&cfg)
                    .map(|()| cfg)
                    .map_err(config::LoadError::Io)
            });
            match dismissal {
                Ok(cfg) => self.cfg = cfg,
                Err(e) => {
                    self.save_error = Some(format!(
                        "Couldn't save the pin-tip dismissal to {}: {e}",
                        config::path().display()
                    ));
                    return; // keep the pin tip open so the error is visible
                }
            }
        }
        self.set_visible(ctx, false);
    }

    /// Settings' Save: merged into the file as it is now (so hand edits to other keys survive),
    /// then the refresher runs at once with the new hidden list and interval.
    fn save(&mut self, ctx: &egui::Context) {
        let View::Settings(d) = &self.view else {
            return;
        };
        let cfg = match config::load_checked() {
            Ok(base) => d.apply(&base),
            Err(e) => {
                // the file exists but is broken: refuse to replace it with defaults
                self.save_error = Some(format!("Couldn't read {}: {e}", config::path().display()));
                return;
            }
        };
        match config::save(&cfg) {
            Ok(()) => {
                self.cfg = cfg;
                // a fetch that was in flight with the old hidden list must not restore
                // hidden providers to the popup or the tooltip
                self.providers =
                    logic::shown(&std::mem::take(&mut self.providers), &self.cfg.hidden);
                #[cfg(any(windows, target_os = "macos"))]
                self.refresh_tooltip();
                let _ = self.wake.send(()); // newly shown providers get fetched at once
                self.close(ctx);
            }
            Err(e) => {
                self.save_error = Some(format!("Couldn't save {}: {e}", config::path().display()))
            }
        }
    }

    #[cfg(windows)]
    fn toggle_autostart(&self) {
        use leftovers_tray::autostart;
        let on = !autostart::enabled(RUN_NAME);
        if let Ok(exe) = std::env::current_exe() {
            autostart::set(RUN_NAME, &exe.display().to_string(), on);
        }
        if let Some(t) = &self.tray {
            t.set_autostart(autostart::enabled(RUN_NAME)); // the real state, even if reg failed
        }
    }

    /// "Install and restart" (Windows): download and verify off the UI thread, then swap the
    /// exe and start the new version. Without a published checksum the install is refused.
    #[cfg(windows)]
    fn start_install(&mut self, ctx: &egui::Context) {
        if self.installing {
            return; // one installer at a time: they would share leftovers-tray.new.exe
        }
        let View::Update(UpdateState::Done(update::Check::Newer(rel))) = &self.view else {
            return;
        };
        let rel = (**rel).clone();
        let (url, sha) = match (&rel.exe_url, &rel.exe_sha256) {
            (Some(u), Some(s)) => (u.clone(), s.clone()),
            _ => {
                let reason = rel.no_checksum_reason().unwrap_or("No verified download");
                self.view = View::Update(UpdateState::Failed {
                    msg: format!("{reason}, so it can't be installed automatically."),
                    page: rel.page_url.clone(),
                });
                ctx.request_repaint();
                return;
            }
        };
        self.installing = true;
        self.view = View::Update(UpdateState::Downloading(Box::new(rel.clone())));
        ctx.request_repaint();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            match update::install_and_restart(&url, &sha) {
                Ok(()) => {
                    let _ = tx.send(Msg::UpdateInstalled);
                }
                Err(msg) => {
                    let _ = tx.send(Msg::UpdateInstallFailed(msg, rel.page_url));
                }
            }
            ctx.request_repaint(); // wake an idle UI to process the result
        });
    }

    fn quit(&mut self) -> ! {
        #[cfg(any(windows, target_os = "macos"))]
        drop(self.tray.take()); // removes the icon now, not when Windows next notices the dead process
        std::process::exit(0)
    }
}

fn tint(ui: &Ui, provider: &str) -> Color32 {
    let dark = ui.visuals().dark_mode;
    let hex = match provider {
        "Nous" if !dark => "#a16207",
        "OpenCode" if !dark => "#047857",
        "Claude" => "#d97757",
        "Antigravity" => "#4c8bf5",
        "OpenRouter" => "#8b8ff8",
        "Mistral" => "#ff7000",
        "OpenCode" => "#34d399",
        "fx" => "#f472b6",
        "Kiro" => "#a855f7",
        "Nous" => "#facc15",
        _ => return ui.visuals().selection.bg_fill,
    };
    Color32::from_hex(hex).unwrap_or(ui.visuals().selection.bg_fill)
}

/// The popup: best pick, then every account's bars.
fn panel(
    ui: &mut Ui,
    providers: &[Value],
    cfg: &config::Config,
    loaded: bool,
    failed: bool,
    now: f64,
) {
    if failed {
        let text = if providers.is_empty() {
            "⚠ last refresh failed" // nothing earlier to show either
        } else {
            "⚠ last refresh failed · showing the one before"
        };
        ui.colored_label(ui.visuals().error_fg_color, text);
    }
    let best = (!failed)
        .then(|| logic::best_pick_line(providers, &cfg.names, &cfg.order, now))
        .flatten();
    if let Some(line) = best {
        ui.label(RichText::new(line).strong());
        ui.separator();
    }
    if providers.is_empty() && !failed {
        ui.label(if !loaded {
            "Loading…"
        } else if leftovers::provider_names().all(|n| cfg.hidden.iter().any(|h| h == n)) {
            "All providers are hidden. Open Settings… to show some."
        } else if !cfg.hidden.is_empty() {
            "Nothing to show. Some providers are hidden. Open Settings… to show them, or sign in to a shown CLI."
        } else {
            "No logins found. Sign in to a supported CLI first."
        });
    }
    for g in logic::groups(providers, &cfg.order) {
        let n = g.accounts.len();
        for (k, &i) in g.accounts.iter().enumerate() {
            let p = &providers[i];
            let account = p["account"].as_str().unwrap_or("");
            let tint = tint(ui, &g.name);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&g.name).strong().color(tint));
                let name = logic::lookup(&cfg.names, &g.name, account);
                let who = if !name.is_empty() {
                    name
                } else if n > 1 {
                    format!("{}/{n}", k + 1)
                } else {
                    String::new()
                };
                // the email stays hidden, like the widget's blur; a long custom name is cut
                // with "…" at the popup's edge instead of running past it
                ui.add(egui::Label::new(RichText::new(who).weak()).truncate());
            });
            let limits = p["limits"].as_array().map_or(&[][..], Vec::as_slice);
            if p["error"].as_str().is_some_and(|e| !e.is_empty()) {
                ui.label(RichText::new(logic::cached_note(p, now)).small().weak());
            }
            if p["stale"].as_bool().unwrap_or(false) {
                // the session-log fallback: numbers from the last CLI run, not this refresh
                ui.label(RichText::new("from the last CLI run · not this refresh").small().weak());
            }
            let tickets = logic::tickets_text(p, failed);
            for (j, l) in limits.iter().enumerate() {
                bar(ui, l, if j == 0 { &tickets } else { "" }, tint, now);
            }
            ui.add_space(6.0);
        }
    }
}

fn settings(ui: &mut Ui, d: &mut Draft, error: Option<&str>) -> Option<Act> {
    let mut act = None;
    ui.heading("Providers");
    ui.label(
        RichText::new("Unticked ones aren't fetched or shown. The popup uses this order.").weak(),
    );
    let (n, mut swap) = (d.providers.len(), None);
    for (i, p) in d.providers.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.checkbox(&mut p.shown, p.name.as_str());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(i + 1 < n, egui::Button::new("↓").small())
                    .clicked()
                {
                    swap = Some((i, false));
                }
                if ui
                    .add_enabled(i > 0, egui::Button::new("↑").small())
                    .clicked()
                {
                    swap = Some((i, true));
                }
            });
        });
    }
    match swap {
        Some((i, true)) => d.move_up(i),
        Some((i, false)) => d.move_down(i),
        None => {}
    }
    if ui.button("Reset to A–Z").clicked() {
        d.reset_order();
    }
    ui.separator();
    ui.heading("Account names");
    if d.accounts.is_empty() {
        ui.label(RichText::new("No accounts to name in the last refresh.").weak());
    }
    egui::Grid::new("names").num_columns(2).show(ui, |ui| {
        for a in &mut d.accounts {
            ui.label(&a.label).on_hover_text(&a.account);
            ui.add(egui::TextEdit::singleline(&mut a.name).hint_text("name"));
            ui.end_row();
        }
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Refresh every");
        ui.add(egui::DragValue::new(&mut d.refresh_minutes).range(1..=60));
        ui.label("minutes");
    });
    if let Some(e) = error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.button("Save").clicked() {
            act = Some(Act::Save);
        }
        if ui.button("Cancel").clicked() {
            act = Some(Act::Close);
        }
    });
    act
}

fn about(ui: &mut Ui) -> Option<Act> {
    let mut act = None;
    ui.heading(format!("Leftovers {}", env!("CARGO_PKG_VERSION")));
    ui.label("How much of each AI plan you have left, like the Plasma widget.");
    ui.label(RichText::new("Tested on a real Windows PC.").weak());
    if ui.link(URL).clicked() {
        act = Some(Act::Open(URL.to_string()));
    }
    ui.add_space(6.0);
    if ui.button("Show pin tip").clicked() {
        act = Some(Act::PinTip);
    }
    act
}

fn pin_tip(ui: &mut Ui, error: Option<&str>) -> Option<Act> {
    let mut act = None;
    if let Some(e) = error {
        ui.label(RichText::new(e).small().color(ui.visuals().error_fg_color));
        ui.add_space(4.0);
    }
    ui.label("Windows hides new tray icons under the ^ arrow.");
    ui.label(
        RichText::new("Drag the leftovers icon from ^ onto the taskbar to keep it visible.")
            .strong(),
    );
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if ui.button("Open taskbar settings").clicked() {
            act = Some(Act::Open("ms-settings:taskbar".to_string()));
        }
        if ui.button("Got it").clicked() {
            act = Some(Act::Close);
        }
    });
    act
}

/// The "Check for updates…" dialog: progress while the off-thread work runs, then the outcome.
fn update_dialog(ui: &mut Ui, st: &UpdateState, current: &str) -> Option<Act> {
    let mut act = None;
    ui.heading("Check for updates");
    match st {
        UpdateState::Checking => {
            ui.label("Checking GitHub for a newer Windows release…");
        }
        UpdateState::Downloading(rel) => {
            ui.label(format!("Downloading {}…", rel.tag));
        }
        UpdateState::Done(update::Check::UpToDate(v)) => {
            ui.label(format!("You're on the latest version ({v})."));
        }
        UpdateState::Done(update::Check::Newer(rel)) => {
            ui.label(format!("Version {} is available (you have {current}).", rel.tag));
            if ui.link(rel.page_url.as_str()).clicked() {
                act = Some(Act::Open(rel.page_url.clone()));
            }
            #[cfg(windows)]
            if let Some(reason) = rel.no_checksum_reason() {
                ui.label(
                    RichText::new(format!(
                        "{reason}, so it can't be installed automatically — get it from the release page."
                    ))
                    .small()
                    .weak(),
                );
            }
        }
        UpdateState::Done(update::Check::Err(msg)) => {
            ui.colored_label(ui.visuals().error_fg_color, msg);
        }
        UpdateState::Failed { msg, page } => {
            ui.colored_label(ui.visuals().error_fg_color, msg);
            if ui.link(page.as_str()).clicked() {
                act = Some(Act::Open(page.clone()));
            }
        }
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let installable = matches!(
            st,
            UpdateState::Done(update::Check::Newer(rel))
                if rel.exe_url.is_some() && rel.exe_sha256.is_some()
        );
        #[cfg(windows)]
        if installable && ui.button("Install and restart").clicked() {
            act = Some(Act::Install);
        }
        if ui.button(if installable { "Cancel" } else { "OK" }).clicked() {
            act = Some(Act::Close);
        }
    });
    act
}

/// What a limit row's label and bar fill show: (remaining %, low, right-hand label). A null `used`
/// is no measurement: "?" with an empty bar, never a full one — Bar.qml shows the same.
fn row_fill(l: &Value, now: f64) -> (f64, bool, String) {
    let used = l["used"].as_f64();
    let resets = l["resets"].as_f64().filter(|r| *r != 0.0);
    let secs = resets.map_or(0.0, |r| r - now);
    let reset_passed = resets.is_some() && secs <= 0.0;
    let unknown = used.is_none();
    let remaining = if unknown {
        0.0
    } else if reset_passed {
        100.0
    } else {
        (100.0 - used.unwrap_or(0.0)).clamp(0.0, 100.0)
    };
    let low = !unknown && remaining < WARN_LEFT;
    // A numeric bar whose reset has passed is full again: drop the stale saved value
    // (e.g. "$0.00 left") and show the percentage, same decision as the fill.
    let label = match l["value"].as_str().filter(|s| !s.is_empty()) {
        Some(s) if !(used.is_some() && reset_passed) => s.to_string(),
        _ if unknown => "?".into(),
        _ if remaining <= 0.0 => "empty".into(),
        _ => format!("{}%", (remaining + 0.5).floor()),
    };
    let label = if low { format!("{label} !") } else { label };
    (remaining, low, label)
}

/// One limit row, like Bar.qml: label, 🎟, countdown, pace hint, % or value, then the bar.
fn bar(ui: &mut Ui, l: &Value, tickets: &str, tint: Color32, now: f64) {
    let resets = l["resets"].as_f64().filter(|r| *r != 0.0);
    let window = l["window"].as_f64();
    let secs = resets.map_or(0.0, |r| r - now);
    let (remaining, low, value) = row_fill(l, now);
    let pace = logic::pace(l["used"].as_f64(), resets, window, now);
    let v = ui.visuals().clone();
    ui.horizontal(|ui| {
        ui.label(RichText::new(l["name"].as_str().unwrap_or("")).color(v.weak_text_color()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(value).strong().color(if low {
                v.error_fg_color
            } else {
                v.text_color()
            }));
            match pace {
                // same size as the row's text: at .small() the hint is unreadable at normal Windows scaling
                Some(logic::Pace::Over) => {
                    ui.label(RichText::new("↑").color(v.error_fg_color))
                        .on_hover_text("Over pace: at this rate you run out before the reset");
                }
                Some(logic::Pace::Under) => {
                    ui.label(RichText::new("↓").color(v.weak_text_color()))
                        .on_hover_text("Under pace: room left for the rest of the window");
                }
                _ => {}
            }
            if secs > 0.0 {
                ui.label(
                    RichText::new(format!("↻ {}", logic::fmt_dur(secs)))
                        .small()
                        .color(v.weak_text_color()),
                );
            }
            if !tickets.is_empty() {
                ui.label(RichText::new(tickets).small());
            }
        });
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, v.text_color().gamma_multiply(0.15));
    let mut fill = rect;
    fill.set_width(rect.width() * remaining as f32 / 100.0);
    painter.rect_filled(fill, 2.0, if low { v.error_fg_color } else { tint });
    // The pace marker: a 3px line with a 1px contrasting outline, taller than the bar so it
    // reads at normal Windows scaling (a bar-height 2px line vanished next to the fill).
    if let Some(m) = logic::marker(resets, window, now) {
        let x =
            (rect.left() + rect.width() * m as f32).clamp(rect.left() + 3.0, rect.right() - 3.0);
        let (core, edge) = if v.dark_mode {
            (Color32::WHITE, Color32::BLACK)
        } else {
            (Color32::BLACK, Color32::WHITE)
        };
        let h = rect.height() + 4.0; // pokes 2px above and below the 4px bar
        painter.rect_filled(
            egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(5.0, h)),
            1.0,
            edge,
        );
        painter.rect_filled(
            egui::Rect::from_center_size(egui::pos2(x, rect.center().y), egui::vec2(3.0, h)),
            1.0,
            core,
        );
    }
    ui.add_space(4.0);
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, app_frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Data(providers) => {
                    self.cfg = config::load();
                    // filter against the current hidden list: a fetch started before a
                    // settings change must not bring hidden providers back
                    self.providers = logic::shown(&providers, &self.cfg.hidden);
                    self.loaded = true;
                    self.failed = false;
                    #[cfg(any(windows, target_os = "macos"))]
                    self.refresh_tooltip();
                }
                Msg::Failed => {
                    self.loaded = true;
                    self.failed = true;
                    #[cfg(any(windows, target_os = "macos"))]
                    self.refresh_tooltip();
                }
                #[cfg(windows)]
                Msg::Show if self.visible => {
                    // like a fresh show: a focus loss seen this pass must not hide it again
                    self.focused_once = false;
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                #[cfg(windows)]
                Msg::Show => {
                    self.anchor = None; // no click: the corner of the screen
                    self.cfg = config::load();
                    self.show(ctx, app_frame, View::Panel);
                }
                Msg::Tick => {
                    #[cfg(any(windows, target_os = "macos"))]
                    self.refresh_tooltip();
                }
                // A tray click while a dialog is open just brings the dialog back to the front.
                Msg::Toggle(_) | Msg::DblClick(_) if self.visible && !matches!(self.view, View::Panel) => {
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                Msg::Toggle(click) => {
                    if self.visible {
                        self.set_visible(ctx, false);
                    } else if self
                        .hidden_at
                        .is_none_or(|t| t.elapsed() > Duration::from_millis(400))
                    {
                        // physical pixels; converted to points at placement, with the
                        // scale of the monitor holding the icon
                        self.anchor = click.map(|(x, y)| egui::pos2(x as f32, y as f32));
                        self.cfg = config::load();
                        self.show(ctx, app_frame, View::Panel);
                    }
                }
                Msg::DblClick(click) => {
                    // Windows sends a double-click as DOWN, UP, DBLCLK, UP; the handler drops the
                    // trailing UP's Click, so this arm leaves the popup open whether it started
                    // open (first UP hid it) or closed (first UP showed it).
                    if !self.visible {
                        self.anchor = click.map(|(x, y)| egui::pos2(x as f32, y as f32));
                        self.cfg = config::load();
                        self.show(ctx, app_frame, View::Panel);
                    }
                }
                Msg::Settings => {
                    self.cfg = config::load();
                    let draft = Draft::new(&self.cfg, &self.providers);
                    self.show(ctx, app_frame, View::Settings(draft));
                }
                Msg::About => self.show(ctx, app_frame, View::About),
                Msg::OpenGitHub => open(URL),

                // an install is running: keep its Downloading view, don't start another check
                Msg::CheckUpdates if self.installing => {}
                Msg::CheckUpdates => {
                    self.check_gen += 1;
                    let gen = self.check_gen;
                    self.show(ctx, app_frame, View::Update(UpdateState::Checking));
                    let (tx, ctx) = (self.tx.clone(), ctx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(Msg::UpdateCheckDone(gen, update::check()));
                        ctx.request_repaint(); // wake an idle UI to process the result
                    });
                }
                Msg::UpdateCheckDone(gen, result) => {
                    // only the latest check's result counts; the dialog may be closed, and
                    // while an install runs its Downloading view must not be clobbered
                    if gen == self.check_gen && !self.installing {
                        if let View::Update(st) = &mut self.view {
                            if !matches!(st, UpdateState::Downloading(_)) {
                                *st = UpdateState::Done(result);
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                #[cfg(windows)]
                Msg::UpdateInstalled => self.quit(),
                #[cfg(windows)]
                Msg::UpdateInstallFailed(msg, page) => {
                    self.installing = false;
                    if matches!(self.view, View::Update(_)) {
                        self.view = View::Update(UpdateState::Failed { msg, page });
                        ctx.request_repaint();
                    }
                }
                Msg::PinTip => self.show(ctx, app_frame, View::PinTip),

                #[cfg(windows)]
                Msg::Autostart => self.toggle_autostart(),
                Msg::Refresh => {
                    let _ = self.wake.send(());
                }
                Msg::Quit => self.quit(),
            }
        }
        if self.visible {
            if ctx.input(|i| i.viewport().close_requested()) {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose); // the title bar's X only hides
                self.close(ctx);
            } else if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.close(ctx);
            } else if matches!(self.view, View::Panel) {
                match ctx.input(|i| i.viewport().focused) {
                    Some(true) => self.focused_once = true,
                    Some(false) if self.focused_once => {
                        self.set_visible(ctx, false);
                        self.hidden_at = Some(Instant::now());
                    }
                    _ => {}
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, app_frame: &mut eframe::Frame) {
        let now = now();
        let ctx = ui.ctx().clone();
        let monitor = ctx.input(|i| i.viewport().monitor_size);
        let is_panel = matches!(self.view, View::Panel);
        let cur_ppp = ctx.pixels_per_point();
        // Where the popup goes. The anchor is in physical pixels: convert it with the scale of the
        // monitor that holds the icon, not the one the hidden window last sat on. No click (a
        // second launch, the demo): the primary monitor, whose origin is (0, 0).
        let p = self.anchor.unwrap_or(egui::Pos2::ZERO);
        let (target_scale, mrect) = monitor_at(app_frame, p, monitor, f64::from(cur_ppp));
        // the work area (monitor minus taskbar), physical too: same scale
        #[cfg(windows)]
        let work = {
            let s = target_scale as f32;
            leftovers_tray::win::work_area(p.x as i32, p.y as i32)
                .map(|(x, y, w, h)| (x as f32 / s, y as f32 / s, w as f32 / s, h as f32 / s))
        };
        #[cfg(not(windows))]
        let work: Option<config::Rect> = None;
        #[cfg(not(windows))]
        let _ = target_scale; // only the work-area conversion above needs the scale
        let mut max_h = monitor.map_or(800.0, |m| m.y * 0.8);
        if let (true, Some((_, _, _, h))) = (is_panel, work.or(mrect)) {
            max_h = max_h.min(h - 16.0); // place() keeps 8 points inside the work area
        }
        let frame = if is_panel {
            egui::Frame::window(ui.style()).corner_radius(0.0)
        } else {
            egui::Frame::central_panel(ui.style())
        };
        let mut act = None;
        let shown = frame.show(ui, |ui| {
            ui.set_width(WIDTH - 2.0 * frame.inner_margin.leftf() - 2.0);
            // Lay the content out at the full height the screen allows, not at the window's
            // current height: the window is resized to the content below, and a window that
            // starts small could otherwise never grow (the dialogs stayed at the startup
            // size and scrolled). The scroll area stays as the cap for taller content.
            let avail = ui.available_rect_before_wrap();
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(egui::Rect::from_min_size(
                    avail.min,
                    egui::vec2(avail.width(), max_h - 40.0),
                )),
                |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(max_h - 40.0)
                        .show(ui, |ui| {
                            act = match &mut self.view {
                                View::Panel => {
                                    panel(
                                        ui,
                                        &self.providers,
                                        &self.cfg,
                                        self.loaded,
                                        self.failed,
                                        now,
                                    );
                                    None
                                }
                                View::Settings(d) => settings(ui, d, self.save_error.as_deref()),
                                View::About => about(ui),
                                View::Update(st) => update_dialog(ui, st, env!("CARGO_PKG_VERSION")),
                                View::PinTip => pin_tip(ui, self.save_error.as_deref()),
                            }
                        });
                },
            );
        });
        match act {
            Some(Act::Close) => self.close(&ctx),
            Some(Act::Save) => self.save(&ctx),
            Some(Act::Open(target)) => open(&target),
            Some(Act::PinTip) => self.show(&ctx, app_frame, View::PinTip),
            #[cfg(windows)]
            Some(Act::Install) => self.start_install(&ctx),
            None => {}
        }
        // Fit the window to the content, then place it: the popup next to the click, a dialog centred.
        let size = egui::vec2(WIDTH, shown.response.rect.height().min(max_h).ceil());
        // Only the popup's fitted size is remembered for pre-placing it in show(); a dialog's
        // size must not replace it (a tall Settings window would misplace the next popup).
        if is_panel {
            self.last_size = size;
        }
        let inner = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size());
        if inner.is_none_or(|s| (s - size).length() > 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
        if is_panel {
            if let Some(cmd) = self.panel_pos(app_frame, size, monitor, cur_ppp) {
                let outer = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
                if outer.is_none_or(|p| (p - cmd).length() > 1.0) {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(cmd));
                }
            }
        } else if !self.placed {
            // Centre the dialog inside the rect of the monitor it is on — monitors left of or
            // above the primary sit at negative coordinates, at their own scale — as command
            // points, like the popup's placement.
            let on = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min).unwrap_or(egui::Pos2::ZERO);
            // outer_rect is in UI points; monitor bounds are physical pixels — at 150% scaling
            // the raw points would look up the wrong monitor.
            let (scale, rect) = monitor_at(app_frame, to_physical(on, cur_ppp), monitor, f64::from(cur_ppp));
            let (mx, my, mw, mh) = rect.or(monitor.map(|m| (0.0, 0.0, m.x, m.y))).unwrap_or((0.0, 0.0, 1920.0, 1080.0));
            let corner = config::to_command_points(
                ((mx + (mw - size.x) / 2.0).max(mx), (my + (mh - size.y) / 2.0).max(my)),
                scale,
                cur_ppp,
            );
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(corner.0, corner.1)));
            self.placed = true;
        }
        ctx.request_repaint_after(Duration::from_secs(30)); // countdowns
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod tray {
    use super::Msg;
    use eframe::egui;
    use std::sync::mpsc::Sender;
    #[cfg(windows)]
    use tray_icon::menu::CheckMenuItem;
    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub struct Tray {
        icon: TrayIcon,
        #[cfg(windows)]
        autostart: CheckMenuItem,
    }

    impl Tray {
        /// None when the OS refuses the icon; the popup then opens at once, and closing it quits.
        pub fn new(tx: Sender<Msg>, ctx: egui::Context) -> Option<Self> {
            let item = |text: &str| MenuItem::new(text, true, None);
            let (refresh, settings, about, github, updates, quit) = (
                item("Refresh now"),
                item("Settings…"),
                item("About"),
                item("Open on GitHub"),
                item("Check for updates…"),
                item("Quit"),
            );
            #[allow(unused_mut)] // only Windows adds the autostart item
            let mut actions: Vec<(MenuId, fn() -> Msg)> = vec![
                (refresh.id().clone(), || Msg::Refresh),
                (settings.id().clone(), || Msg::Settings),
                (about.id().clone(), || Msg::About),
                (github.id().clone(), || Msg::OpenGitHub),
                (updates.id().clone(), || Msg::CheckUpdates),
                (quit.id().clone(), || Msg::Quit),
            ];
            let sep = PredefinedMenuItem::separator();
            #[cfg(windows)]
            let autostart = CheckMenuItem::new(
                "Start with Windows",
                true,
                leftovers_tray::autostart::enabled(super::RUN_NAME),
                None,
            );
            #[cfg(windows)]
            actions.push((autostart.id().clone(), || Msg::Autostart));
            let menu = Menu::new();
            menu.append_items(&[
                &refresh,
                &sep,
                &settings,
                #[cfg(windows)]
                &autostart,
                &about,
                &github,
                &updates,
                &sep,
                &quit,
            ])
            .ok()?;
            {
                let (tx, ctx) = (tx.clone(), ctx.clone());
                MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                    if let Some((_, msg)) = actions.iter().find(|(id, _)| *id == e.id) {
                        let _ = tx.send(msg());
                        ctx.request_repaint();
                    }
                })));
            }
            // Windows sends a double-click as DOWN, UP, DBLCLK, UP: the final UP arrives as
            // another Click. Drop that one so it doesn't toggle the popup shut right after
            // Msg::DblClick opened it — a double-click ends with the popup open. (AtomicBool,
            // not Cell: set_event_handler needs the closure Send + Sync, and Cell is not Sync.)
            let after_dbl_click = std::sync::atomic::AtomicBool::new(false);
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                match e {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        ..
                    } => {
                        if after_dbl_click.swap(false, std::sync::atomic::Ordering::Relaxed) {
                            return; // the trailing UP of a double-click
                        }
                        let _ = tx.send(Msg::Toggle(Some((position.x, position.y))));
                        ctx.request_repaint();
                    }
                    TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        position,
                        ..
                    } => {
                        after_dbl_click.store(true, std::sync::atomic::Ordering::Relaxed);
                        let _ = tx.send(Msg::DblClick(Some((position.x, position.y))));
                        ctx.request_repaint();
                    }
                    _ => {}
                }
            }));
            let icon = TrayIconBuilder::new()
                .with_icon(icon())
                .with_tooltip("Leftovers: loading…")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()
                .ok()?;
            Some(Tray {
                icon,
                #[cfg(windows)]
                autostart,
            })
        }

        pub fn set_tooltip(&self, text: &str) {
            let _ = self.icon.set_tooltip(Some(text));
        }

        #[cfg(windows)]
        pub fn set_autostart(&self, on: bool) {
            self.autostart.set_checked(on);
        }
    }

    /// 32×32: three rounded bars, long to short, in the widget's Claude orange.
    fn icon() -> tray_icon::Icon {
        let (w, h) = (32u32, 32u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for (row, len) in [(5u32, 28u32), (14, 20), (23, 12)] {
            for y in row..row + 5 {
                for x in 2..2 + len {
                    let i = ((y * w + x) * 4) as usize;
                    rgba[i..i + 4].copy_from_slice(&[0xd9, 0x77, 0x57, 0xff]);
                }
            }
        }
        tray_icon::Icon::from_rgba(rgba, w, h).expect("32×32 RGBA is a valid icon")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ui_points_convert_to_physical_pixels() {
        // 150% scaling: UI point 1400 is physical 2100, which lands on the secondary monitor
        // (primary ends at physical x=1920), not back on the primary
        assert_eq!(to_physical(egui::pos2(1400.0, 900.0), 1.5), egui::pos2(2100.0, 1350.0));
        assert_eq!(to_physical(egui::pos2(10.0, 20.0), 1.0), egui::pos2(10.0, 20.0));
    }

    #[test]
    fn symbol_glyphs_resolve_in_proportional() {
        // ↑ ↓ ↻ ⚠ 🎟 drew as empty boxes: Ubuntu-Light has none of them. symbol_fonts() must
        // make every one resolve in the Proportional family (Hack + the bundled emoji fonts).
        let ctx = egui::Context::default();
        symbol_fonts(&ctx);
        ctx.fonts_mut(|f| {
            let fid = egui::FontId::new(14.0, egui::FontFamily::Proportional);
            for c in ['↑', '↓', '↻', '⚠', '🎟'] {
                assert!(f.has_glyph(&fid, c), "{c} has no glyph in Proportional");
            }
        });
    }

    #[test]
    fn row_fill_unknown_used_is_question_mark_not_full() {
        // a null `used` (OpenCode's percent null, Mistral's "no budget") is no measurement:
        // "?" with an empty bar, never 100% / a full bar — even past its reset
        let l = json!({"name": "Weekly", "used": null, "resets": 100.0});
        let (remaining, low, label) = row_fill(&l, 50.0);
        assert_eq!((remaining, low, label.as_str()), (0.0, false, "?"));
        let (remaining, _, label) = row_fill(&l, 200.0); // reset passed: still unknown, not full
        assert_eq!((remaining, label.as_str()), (0.0, "?"));
        // a `value` label still wins (Mistral's "no budget" line)
        let l = json!({"name": "Vibe", "used": null, "resets": 100.0, "value": "no budget"});
        assert_eq!(row_fill(&l, 50.0).2, "no budget");
        // numeric used behaves as before
        let l = json!({"name": "Weekly", "used": 97.0, "resets": 100.0});
        let (remaining, low, label) = row_fill(&l, 50.0);
        assert_eq!((remaining, low, label.as_str()), (3.0, true, "3% !"));
        let (remaining, low, label) = row_fill(&l, 200.0); // reset passed: full again
        assert_eq!((remaining, low, label.as_str()), (100.0, false, "100%"));
        // a passed reset drops a stale saved value, like the widget
        let l = json!({"name": "Credits", "used": 100.0, "resets": 100.0, "value": "$0.00 left"});
        assert_eq!(row_fill(&l, 200.0).2, "100%");
        assert_eq!(row_fill(&l, 50.0).2, "$0.00 left !");
    }

    #[test]
    fn pin_tip_auto_show_needs_a_readable_config() {
        let d = std::env::temp_dir().join(format!("leftovers-pintip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("tray.json");
        // missing file (first run) or a parseable one: the tip may auto-show
        assert!(pin_tip_file_ok(&path));
        std::fs::write(&path, r#"{"refresh_minutes": 5}"#).unwrap();
        assert!(pin_tip_file_ok(&path));
        // a broken file (e.g. a trailing comma): no auto-show, or the tip could never be closed
        std::fs::write(&path, r#"{"refresh_minutes": 5,}"#).unwrap();
        assert!(!pin_tip_file_ok(&path));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn explorer_is_resolved_by_system_root() {
        // no other test reads SystemRoot; save and restore around the change
        let saved = std::env::var_os("SystemRoot");
        std::env::remove_var("SystemRoot");
        assert_eq!(explorer_exe(), r"C:\Windows\explorer.exe");
        std::env::set_var("SystemRoot", r"D:\Win");
        assert_eq!(explorer_exe(), r"D:\Win\explorer.exe");
        match saved {
            Some(v) => std::env::set_var("SystemRoot", v),
            None => std::env::remove_var("SystemRoot"),
        }
    }
}
