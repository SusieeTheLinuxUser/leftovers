//! `leftovers-tray`: a tray icon whose tooltip is the best-pick line; a left click opens a small
//! popup with the Plasma widget's bars, pace markers and best pick. Built for Windows (macOS
//! later); on Linux there is no tray, so the popup just opens (handy for development).
#![cfg_attr(windows, windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText, Sense, Ui, ViewportCommand};
use leftovers_tray::{config, logic};
use serde_json::Value;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WIDTH: f32 = 360.0;
/// Below this % left a bar turns red and gets " !" (the widget's default "Warn below").
const WARN_LEFT: f64 = 30.0;
const REFRESH: Duration = Duration::from_secs(300);

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))] // the menu items are tray-only
enum Msg {
    Data(Vec<Value>),
    /// Show or hide the popup; the click position in physical pixels, when there is one.
    Toggle(Option<(f64, f64)>),
    Refresh,
    Quit,
}

fn main() -> eframe::Result {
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
    eframe::run_native(
        "leftovers-tray",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Fetches every 5 minutes, or at once on `Msg::Refresh`. `LEFTOVERS_TRAY_DEMO=<file.json>`
/// shows that file instead of fetching and opens the popup once (CI's screenshot check).
fn refresher(tx: Sender<Msg>, wake: Receiver<()>, ctx: egui::Context) {
    let demo = std::env::var_os("LEFTOVERS_TRAY_DEMO");
    loop {
        let data = match &demo {
            Some(file) => std::fs::read_to_string(file)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok()),
            None => Some(leftovers::report(
                &config::load().hidden.into_iter().collect(),
            )),
        };
        let providers = data
            .and_then(|v: Value| v["providers"].as_array().cloned())
            .unwrap_or_default();
        if tx.send(Msg::Data(providers)).is_err() {
            return;
        }
        ctx.request_repaint();
        if let Err(mpsc::RecvTimeoutError::Disconnected) = wake.recv_timeout(REFRESH) {
            return;
        }
    }
}

struct App {
    rx: Receiver<Msg>,
    wake: Sender<()>,
    providers: Vec<Value>,
    loaded: bool,
    cfg: config::Config,
    visible: bool,
    /// Got focus since it was shown: losing it again hides the popup.
    focused_once: bool,
    /// When focus loss hid it: the tray click that caused that loss must not reopen it.
    hidden_at: Option<Instant>,
    /// Where the popup goes, in points (None: the monitor's bottom-right corner).
    anchor: Option<egui::Pos2>,
    /// Without a tray icon nothing could reopen the popup, so hiding it quits instead.
    has_tray: bool,
    #[cfg(any(windows, target_os = "macos"))]
    tray: Option<tray::Tray>,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let (wake, wake_rx) = mpsc::channel();
        {
            let (tx, ctx) = (tx.clone(), ctx.clone());
            std::thread::spawn(move || refresher(tx, wake_rx, ctx));
        }
        #[cfg(any(windows, target_os = "macos"))]
        let tray = tray::Tray::new(tx.clone(), ctx.clone());
        #[cfg(any(windows, target_os = "macos"))]
        let has_tray = tray.is_some();
        #[cfg(not(any(windows, target_os = "macos")))]
        let has_tray = false;
        if !has_tray || std::env::var_os("LEFTOVERS_TRAY_DEMO").is_some() {
            let _ = tx.send(Msg::Toggle(None)); // no tray to click (or CI): just show it
        }
        Self {
            rx,
            wake,
            providers: vec![],
            loaded: false,
            cfg: config::load(),
            visible: false,
            focused_once: false,
            hidden_at: None,
            anchor: None,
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

    fn quit(&mut self) -> ! {
        #[cfg(any(windows, target_os = "macos"))]
        drop(self.tray.take()); // removes the icon now, not when Windows next notices the dead process
        std::process::exit(0)
    }

    fn tint(&self, ui: &Ui, provider: &str) -> Color32 {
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

    fn content(&self, ui: &mut Ui, now: f64) {
        if let Some(line) =
            logic::best_pick_line(&self.providers, &self.cfg.names, &self.cfg.order, now)
        {
            ui.label(RichText::new(line).strong());
            ui.separator();
        }
        if self.providers.is_empty() {
            ui.label(if self.loaded {
                "No logins found. Sign in to a supported CLI first."
            } else {
                "Loading…"
            });
        }
        for g in logic::groups(&self.providers, &self.cfg.order) {
            let n = g.accounts.len();
            for (k, &i) in g.accounts.iter().enumerate() {
                let p = &self.providers[i];
                let account = p["account"].as_str().unwrap_or("");
                let tint = self.tint(ui, &g.name);
                ui.horizontal(|ui| {
                    let head = ui.add(
                        egui::Label::new(RichText::new(&g.name).strong().color(tint))
                            .sense(Sense::click()),
                    );
                    let name = logic::lookup(&self.cfg.names, &g.name, account);
                    let who = if !name.is_empty() {
                        name
                    } else if n > 1 {
                        format!("{}/{n}", k + 1)
                    } else {
                        String::new()
                    };
                    ui.label(RichText::new(who).weak());
                    // the email stays hidden, like the widget's blur; the key goes to the clipboard
                    if !account.is_empty()
                        && head
                            .on_hover_text("Click to copy this account's key for tray.json")
                            .clicked()
                    {
                        ui.ctx().copy_text(format!("{}|{account}", g.name));
                    }
                });
                let limits = p["limits"].as_array().map_or(&[][..], Vec::as_slice);
                if let Some(err) = p["error"].as_str().filter(|e| !e.is_empty()) {
                    let pre = if limits.is_empty() {
                        ""
                    } else {
                        "last known numbers · "
                    };
                    ui.label(RichText::new(format!("{pre}{err}")).small().weak());
                }
                let tickets = p["tickets"].as_i64().unwrap_or(0);
                for (j, l) in limits.iter().enumerate() {
                    bar(ui, l, if j == 0 { tickets } else { 0 }, tint, now);
                }
                ui.add_space(6.0);
            }
        }
    }
}

/// One limit row, like Bar.qml: label, 🎟, countdown, pace hint, "N days left", % or value, then the bar.
fn bar(ui: &mut Ui, l: &Value, tickets: i64, tint: Color32, now: f64) {
    let used = l["used"].as_f64().unwrap_or(0.0); // Bar.qml's `real used` reads a null as 0 too
    let resets = l["resets"].as_f64().filter(|r| *r != 0.0);
    let window = l["window"].as_f64();
    let secs = resets.map_or(0.0, |r| r - now);
    let remaining = if resets.is_some() && secs <= 0.0 {
        100.0
    } else {
        (100.0 - used).clamp(0.0, 100.0)
    };
    let low = remaining < WARN_LEFT;
    let pace = logic::pace(l["used"].as_f64(), resets, window, now);
    let v = ui.visuals().clone();
    ui.horizontal(|ui| {
        ui.label(RichText::new(l["name"].as_str().unwrap_or("")).color(v.weak_text_color()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let value = match l["value"].as_str().filter(|s| !s.is_empty()) {
                Some(s) => s.to_string(),
                None if remaining <= 0.0 => "empty".into(),
                None => format!("{}%", (remaining + 0.5).floor()),
            };
            let value = if low { format!("{value} !") } else { value };
            ui.label(RichText::new(value).strong().color(if low {
                v.error_fg_color
            } else {
                v.text_color()
            }));
            if let Some(ends) = l["ends"].as_f64() {
                let days = ((ends - now) / 86400.0).ceil();
                if days > 0.0 {
                    let text = if days == 1.0 {
                        "1 day left".into()
                    } else {
                        format!("{days} days left")
                    };
                    ui.label(RichText::new(text).small().color(if days <= 7.0 {
                        v.warn_fg_color
                    } else {
                        v.weak_text_color()
                    }));
                }
            }
            match pace {
                Some(logic::Pace::Over) => {
                    ui.label(RichText::new("↑").small().color(v.error_fg_color))
                        .on_hover_text("Over pace: at this rate you run out before the reset");
                }
                Some(logic::Pace::Under) => {
                    ui.label(RichText::new("↓").small().color(v.weak_text_color()))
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
            if tickets > 0 {
                ui.label(RichText::new(format!("🎟 {tickets}")).small());
            }
        });
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, v.text_color().gamma_multiply(0.15));
    let mut fill = rect;
    fill.set_width(rect.width() * remaining as f32 / 100.0);
    painter.rect_filled(fill, 2.0, if low { v.error_fg_color } else { tint });
    // The pace marker: a 2px line with a 1px contrasting outline, readable over fill and track.
    if let Some(m) = logic::marker(resets, window, now) {
        let x =
            (rect.left() + rect.width() * m as f32).clamp(rect.left() + 2.0, rect.right() - 2.0);
        let (core, edge) = if v.dark_mode {
            (Color32::WHITE, Color32::BLACK)
        } else {
            (Color32::BLACK, Color32::WHITE)
        };
        painter.rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(x, rect.center().y),
                egui::vec2(4.0, rect.height()),
            ),
            1.0,
            edge,
        );
        painter.rect_filled(
            egui::Rect::from_center_size(
                egui::pos2(x, rect.center().y),
                egui::vec2(2.0, rect.height()),
            ),
            1.0,
            core,
        );
    }
    ui.add_space(4.0);
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Data(providers) => {
                    self.providers = providers;
                    self.loaded = true;
                    self.cfg = config::load();
                    #[cfg(any(windows, target_os = "macos"))]
                    if let Some(t) = &self.tray {
                        t.set_tooltip(&config::tooltip(logic::best_pick_line(
                            &self.providers,
                            &self.cfg.names,
                            &self.cfg.order,
                            now(),
                        )));
                    }
                }
                Msg::Toggle(click) => {
                    if self.visible {
                        self.set_visible(ctx, false);
                    } else if self
                        .hidden_at
                        .is_none_or(|t| t.elapsed() > Duration::from_millis(400))
                    {
                        let ppp = ctx.pixels_per_point();
                        self.anchor =
                            click.map(|(x, y)| egui::pos2(x as f32 / ppp, y as f32 / ppp));
                        self.cfg = config::load();
                        self.set_visible(ctx, true);
                    }
                }
                Msg::Refresh => {
                    let _ = self.wake.send(());
                }
                Msg::Quit => self.quit(),
            }
        }
        if self.visible {
            match ctx.input(|i| i.viewport().focused) {
                Some(true) => self.focused_once = true,
                Some(false) if self.focused_once => {
                    self.set_visible(ctx, false);
                    self.hidden_at = Some(Instant::now());
                }
                _ => {}
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.set_visible(ctx, false);
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let now = now();
        let frame = egui::Frame::window(ui.style()).corner_radius(0.0);
        let shown = frame.show(ui, |ui| {
            ui.set_width(WIDTH - 2.0 * frame.inner_margin.leftf() - 2.0);
            self.content(ui, now)
        });
        // Fit the window to the content, then place it next to the click.
        let ctx = ui.ctx().clone();
        let monitor = ctx.input(|i| i.viewport().monitor_size);
        let max_h = monitor.map_or(800.0, |m| m.y * 0.8);
        let size = egui::vec2(WIDTH, shown.response.rect.height().min(max_h).ceil());
        let inner = ctx.input(|i| i.viewport().inner_rect).map(|r| r.size());
        if inner.is_none_or(|s| (s - size).length() > 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
        let click = self
            .anchor
            .or(monitor.map(|m| egui::pos2(m.x - 8.0, m.y - 48.0)))
            .unwrap_or(egui::pos2(8.0, 8.0));
        let (x, y) = config::place(
            (click.x, click.y),
            (size.x, size.y),
            monitor.map(|m| (m.x, m.y)),
        );
        let outer = ctx.input(|i| i.viewport().outer_rect).map(|r| r.min);
        if outer.is_none_or(|p| (p - egui::pos2(x, y)).length() > 1.0) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x, y)));
        }
        ctx.request_repaint_after(Duration::from_secs(30)); // countdowns
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod tray {
    use super::Msg;
    use eframe::egui;
    use std::sync::mpsc::Sender;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub struct Tray(TrayIcon);

    impl Tray {
        /// None when the OS refuses the icon; the popup then opens at once, and closing it quits.
        pub fn new(tx: Sender<Msg>, ctx: egui::Context) -> Option<Self> {
            let (refresh, quit) = (
                MenuItem::new("Refresh now", true, None),
                MenuItem::new("Quit", true, None),
            );
            let menu = Menu::new();
            menu.append_items(&[&refresh, &PredefinedMenuItem::separator(), &quit])
                .ok()?;
            let ids = (refresh.id().clone(), quit.id().clone());
            {
                let (tx, ctx) = (tx.clone(), ctx.clone());
                MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                    let msg = if e.id == ids.0 {
                        Msg::Refresh
                    } else if e.id == ids.1 {
                        Msg::Quit
                    } else {
                        return;
                    };
                    let _ = tx.send(msg);
                    ctx.request_repaint();
                })));
            }
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } = e
                {
                    let _ = tx.send(Msg::Toggle(Some((position.x, position.y))));
                    ctx.request_repaint();
                }
            }));
            let icon = TrayIconBuilder::new()
                .with_icon(icon())
                .with_tooltip("Leftovers: loading…")
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build();
            icon.ok().map(Tray)
        }

        pub fn set_tooltip(&self, text: &str) {
            let _ = self.0.set_tooltip(Some(text));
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
