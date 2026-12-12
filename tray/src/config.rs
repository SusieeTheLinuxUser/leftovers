//! The tray's own settings: `~/.config/leftovers/tray.json` (under the user profile on Windows),
//! written by the tray's Settings window and re-read on every refresh so edits apply live.

use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// `{"<provider>|<account>": "Name"}`, the widget's `accountNames`.
    pub names: Map<String, Value>,
    /// Providers listed first, in this order; the rest A–Z (the widget's `providerOrder`).
    pub order: Vec<String>,
    /// Providers not fetched or shown (the widget's unticked ones).
    pub hidden: Vec<String>,
    /// Minutes between refreshes, clamped to 1..=60 when read.
    pub refresh_minutes: u64,
    /// Whether the "pin the widget" tip has been dismissed for good.
    pub pin_tip_dismissed: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            names: Map::new(),
            order: Vec::new(),
            hidden: Vec::new(),
            refresh_minutes: 5,
            pin_tip_dismissed: false,
        }
    }
}

pub fn path() -> PathBuf {
    PathBuf::from(leftovers::home())
        .join(".config")
        .join("leftovers")
        .join("tray.json")
}

/// Tolerant, like names.js `parse`: bad JSON or a wrong-typed field is just the default.
pub fn parse(text: &str) -> Config {
    let v: Value = serde_json::from_str(text).unwrap_or_default();
    let strings = |k: &str| -> Vec<String> {
        v.get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect()
    };
    Config {
        names: v
            .get("names")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        order: strings("order"),
        hidden: strings("hidden"),
        refresh_minutes: v
            .get("refresh_minutes")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .clamp(1, 60),
        pin_tip_dismissed: v
            .get("pin_tip_dismissed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

/// Pretty JSON for the file: exactly the five keys, in this order, with a trailing newline.
pub fn to_json(cfg: &Config) -> String {
    let mut s = serde_json::to_string_pretty(&serde_json::json!({
        "names": cfg.names,
        "order": cfg.order,
        "hidden": cfg.hidden,
        "refresh_minutes": cfg.refresh_minutes,
        "pin_tip_dismissed": cfg.pin_tip_dismissed,
    }))
    .expect("Config serialises to JSON");
    s.push('\n');
    s
}

pub fn load() -> Config {
    load_from(&path())
}

/// The config at `path`, or `Config::default()` when the file is missing or unreadable.
pub fn load_from(path: &std::path::Path) -> Config {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => Config::default(),
    }
}

/// Why `load_checked_from` failed: the file exists but can't be used. A missing file is not an
/// error (it loads as defaults) — but an existing one must never be replaced by defaults, so
/// the write paths check with this first.
#[derive(Debug)]
pub enum LoadError {
    Io(std::io::Error),
    NotJson(serde_json::Error),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(e) => write!(f, "can't read it: {e}"),
            LoadError::NotJson(e) => write!(f, "not JSON: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Like `load`, but reports an existing file that can't be read or isn't JSON at all. Only a
/// missing file yields `Ok(Config::default())`; field-level quirks still parse tolerantly.
pub fn load_checked() -> Result<Config, LoadError> {
    load_checked_from(&path())
}

pub fn load_checked_from(path: &std::path::Path) -> Result<Config, LoadError> {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(_) => Ok(parse(&text)),
            Err(e) => Err(LoadError::NotJson(e)),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(LoadError::Io(e)),
    }
}

pub fn save(cfg: &Config) -> std::io::Result<()> {
    save_to(&path(), cfg)
}

/// Per-save sequence, so even two overlapping saves in one process get distinct temp files.
static SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Write the config to `path` via a unique sibling temp file (pid + sequence, created
/// exclusively, so concurrent saves can't clobber each other's), renamed over `path` only on
/// success. Only a temp file this call created is ever removed: when `create_new` fails because
/// the file already exists (e.g. a crashed run whose pid got reused), that foreign file is left
/// alone and the save just fails.
pub fn save_to(path: &std::path::Path, cfg: &Config) -> std::io::Result<()> {
    let seq = SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    save_to_seq(path, cfg, seq)
}

/// The save with an explicit sequence number (tests pass one that can't collide with the counter).
fn save_to_seq(path: &std::path::Path, cfg: &Config, seq: u64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(format!(".tmp{}-{seq}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?; // Err here: the file is not ours, so don't remove it
    use std::io::Write;
    let written = f.write_all(to_json(cfg).as_bytes());
    drop(f);
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp); // we created it: clean up
        return Err(e);
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp); // we created it: clean up
    })
}

/// The tray tooltip: the best-pick line, cut to the 127 UTF-16 code units a Windows tooltip
/// holds (NOTIFYICONDATA `szTip` is 128 units including the NUL). Truncating by code units can
/// split a surrogate pair, so count in units and stop before one.
pub fn tooltip(line: Option<String>) -> String {
    let s = line.unwrap_or_else(|| "Leftovers: nothing to rank yet".into());
    if s.encode_utf16().count() <= 127 {
        return s;
    }
    let mut out = String::new();
    let mut units = 0;
    for c in s.chars() {
        let len = c.len_utf16();
        if units + len > 126 {
            break;
        }
        units += len;
        out.push(c);
    }
    out.push('…');
    out
}

/// A screen rect (x, y, w, h) in points.
pub type Rect = (f32, f32, f32, f32);

/// Top-left corner for the popup, in points, next to the click on the taskbar's side of it:
/// above for a bottom taskbar, below for a top one, beside it for a left or right one (Windows
/// 10). `monitor` is the clicked monitor's rect — monitors left of or above the primary sit at
/// negative coordinates — and `work` its work area (the monitor minus the taskbar), when known.
/// The taskbar's side is where the click lies outside the work area, else (auto-hide, or no work
/// area) the monitor edge nearest the click, bottom first on a tie. The popup is kept 8 points
/// inside the work area, so it never covers the taskbar; a click outside every monitor is left
/// unclamped.
pub fn place(
    click: (f32, f32),
    size: (f32, f32),
    monitor: Option<Rect>,
    work: Option<Rect>,
) -> (f32, f32) {
    let ((cx, cy), (w, h)) = (click, size);
    // half-open rects (pixels run 0..w-1): a click exactly on a monitor's right/bottom edge belongs
    // to the next one, like monitor_at's bounds
    let Some((mx, my, mw, mh)) =
        monitor.filter(|(x, y, rw, rh)| cx >= *x && cx < x + rw && cy >= *y && cy < y + rh)
    else {
        return (cx - w / 2.0, cy - h - 12.0); // above the click
    };
    let (ax, ay, aw, ah) = work.unwrap_or((mx, my, mw, mh));
    let (above, below) = ((cx - w / 2.0, cy - h - 12.0), (cx - w / 2.0, cy + 12.0));
    let (right_of, left_of) = ((cx + 12.0, cy - h / 2.0), (cx - w - 12.0, cy - h / 2.0));
    // the work area's right/bottom edge is outside it too (half-open): a click there is beside the taskbar
    let (x, y) = if cy >= ay + ah {
        above
    } else if cy < ay {
        below
    } else if cx < ax {
        right_of
    } else if cx >= ax + aw {
        left_of
    } else {
        // nearest monitor edge; min_by keeps the first of equal ones, so bottom wins ties
        [
            (my + mh - cy, above),
            (cy - my, below),
            (cx - mx, right_of),
            (mx + mw - cx, left_of),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(above, |(_, p)| p)
    };
    (
        x.clamp(ax + 8.0, (ax + aw - w - 8.0).max(ax + 8.0)),
        y.clamp(ay + 8.0, (ay + ah - h - 8.0).max(ay + 8.0)),
    )
}

/// `place()` returns points in the target monitor's scale, but egui-winit multiplies
/// `ViewportCommand::OuterPosition` by the CURRENT window's pixels-per-point to get physical
/// pixels. So convert: target points → physical (× target scale) → command points (÷ current ppp).
pub fn to_command_points(pos: (f32, f32), target_scale: f64, current_ppp: f32) -> (f32, f32) {
    (
        pos.0 * target_scale as f32 / current_ppp,
        pos.1 * target_scale as f32 / current_ppp,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_command_points_converts_scales() {
        // same scale: identity
        assert_eq!(to_command_points((100.0, 200.0), 1.5, 1.5), (100.0, 200.0));
        // icon on a 2x monitor, window currently on a 1x one: physical 2x, command in 1x points
        assert_eq!(to_command_points((100.0, 50.0), 2.0, 1.0), (200.0, 100.0));
        // reverse: icon on 1x, window on 2x
        assert_eq!(to_command_points((100.0, 50.0), 1.0, 2.0), (50.0, 25.0));
    }

    #[test]
    fn parse_is_tolerant() {
        assert_eq!(parse(""), Config::default());
        assert_eq!(parse("not json"), Config::default());
        assert_eq!(
            parse(r#"{"names": [], "order": "x", "hidden": [1, "Kiro"]}"#).hidden,
            vec!["Kiro"]
        );
        let c = parse(r#"{"names": {"Claude|you@example.com": "Claude Uni"}}"#);
        assert_eq!(c.names["Claude|you@example.com"], "Claude Uni");
        assert!(c.order.is_empty() && c.hidden.is_empty());
        assert!(
            path().ends_with(".config/leftovers/tray.json")
                || path().ends_with(r".config\leftovers\tray.json")
        );
    }

    #[test]
    fn to_json_round_trips() {
        let mut names = Map::new();
        names.insert(
            "Claude|you@example.com".into(),
            Value::String("Claude Uni".into()),
        );
        let c = Config {
            names,
            order: vec!["Claude".into()],
            hidden: vec!["Kiro".into()],
            refresh_minutes: 15,
            pin_tip_dismissed: true,
        };
        assert_eq!(parse(&to_json(&c)), c);
        assert_eq!(parse(&to_json(&Config::default())), Config::default());
    }

    #[test]
    fn refresh_minutes_clamped() {
        let rm = |extra: &str| parse(&format!(r#"{{"refresh_minutes": {extra}}}"#)).refresh_minutes;
        assert_eq!(rm("0"), 1);
        assert_eq!(rm("999"), 60);
        assert_eq!(rm("-3"), 5);
        assert_eq!(rm(r#""10""#), 5);
        assert_eq!(parse("{}").refresh_minutes, 5);
    }

    #[test]
    fn to_json_default_keys_in_order() {
        let s = to_json(&Config::default());
        assert!(s.contains("\"refresh_minutes\": 5"));
        let mut at = 0;
        for key in [
            "\"names\"",
            "\"order\"",
            "\"hidden\"",
            "\"refresh_minutes\"",
            "\"pin_tip_dismissed\"",
        ] {
            let i = s[at..].find(key).expect("key present") + at;
            assert!(i >= at, "keys out of order");
            at = i;
        }
        assert!(s.ends_with('\n'));
    }

    #[test]
    fn save_to_then_load_from() {
        let dir = std::env::temp_dir().join(format!("leftovers-tray-test-{}", std::process::id()));
        let file = dir.join("a/b/tray.json");
        let mut names = Map::new();
        names.insert("Kiro|me@example.com".into(), Value::String("Kiro".into()));
        let c = Config {
            names,
            order: vec!["Kiro".into()],
            hidden: vec!["Claude".into()],
            refresh_minutes: 15,
            pin_tip_dismissed: true,
        };
        save_to(&file, &c).expect("save succeeds");
        assert_eq!(load_from(&file), c);
        let saved = std::fs::read_to_string(&file).expect("file written");
        assert_eq!(saved, to_json(&c));
        let leftovers: Vec<_> = std::fs::read_dir(dir.join("a/b"))
            .expect("dir readable")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no .tmp* left: {leftovers:?}");
        let missing = dir.join("a/b/missing.json");
        assert_eq!(load_from(&missing), Config::default());
        std::fs::remove_dir_all(&dir).expect("temp dir removed");
    }

    #[test]
    fn save_to_leaves_a_foreign_tmp_file_alone() {
        let dir =
            std::env::temp_dir().join(format!("leftovers-tray-foreign-{}", std::process::id()));
        let file = dir.join("tray.json");
        std::fs::create_dir_all(&dir).unwrap();
        let seq = u64::MAX; // the per-process counter never reaches this in a test run
        let mut tmp_name = file.as_os_str().to_os_string();
        tmp_name.push(format!(".tmp{}-{seq}", std::process::id()));
        let tmp = PathBuf::from(tmp_name);
        std::fs::write(&tmp, "not ours").unwrap();
        assert!(
            save_to_seq(&file, &Config::default(), seq).is_err(),
            "the save fails when its tmp file already exists"
        );
        assert_eq!(
            std::fs::read_to_string(&tmp).unwrap(),
            "not ours",
            "a temp file this call didn't create is not removed"
        );
        assert!(!file.exists(), "the config file is untouched");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn load_checked_distinguishes_missing_from_broken() {
        let dir = std::env::temp_dir().join(format!("leftovers-tray-check-{}", std::process::id()));
        let file = dir.join("tray.json");
        // missing: defaults, no error
        assert_eq!(
            load_checked_from(&file).expect("missing is ok"),
            Config::default()
        );
        // valid JSON with a wrong-typed field: still fine, parsed tolerantly
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, r#"{"hidden": [1, "Kiro"]}"#).unwrap();
        assert_eq!(
            load_checked_from(&file).expect("json is ok").hidden,
            vec!["Kiro"]
        );
        // exists but not JSON: an error, so a save must not overwrite it with defaults
        std::fs::write(&file, "not json").unwrap();
        assert!(matches!(
            load_checked_from(&file),
            Err(LoadError::NotJson(_))
        ));
        // exists but not UTF-8: also an error
        std::fs::write(&file, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(load_checked_from(&file), Err(LoadError::Io(_))));
        std::fs::remove_dir_all(&dir).expect("temp dir removed");
    }

    #[test]
    fn tooltip_fits_windows() {
        assert_eq!(tooltip(None), "Leftovers: nothing to rank yet");
        assert_eq!(
            tooltip(Some("Best pick: Claude".into())),
            "Best pick: Claude"
        );
        let long = "é".repeat(200);
        let t = tooltip(Some(long));
        assert_eq!(t.chars().count(), 127);
        assert_eq!(t.encode_utf16().count(), 127);
        assert!(t.ends_with('…'));
        assert_eq!(tooltip(Some("x".repeat(127))), "x".repeat(127));
        // an astral-plane char is 2 UTF-16 units: 63 emoji (126 units) + … = 127 units, no split pair
        let t = tooltip(Some("😀".repeat(100)));
        assert_eq!(t.encode_utf16().count(), 127);
        assert_eq!(t.chars().count(), 64);
        assert!(t.ends_with('…'));
    }

    #[test]
    fn place_above_or_below_the_click() {
        // bottom taskbar: above the click, centred; monitor rect (0, 0, 1920, 1080)
        assert_eq!(
            place(
                (500.0, 1060.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (320.0, 748.0)
        );
        // near the right edge: pulled back onto the monitor
        assert_eq!(
            place(
                (1900.0, 1060.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (1552.0, 748.0)
        );
        // top taskbar: no room above, so below
        assert_eq!(
            place(
                (100.0, 10.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (8.0, 22.0)
        );
        // a click on a second monitor to the right isn't clamped to the first one
        assert_eq!(
            place(
                (2500.0, 1060.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (2320.0, 748.0)
        );
        // a monitor left of the primary sits at negative x: clamp inside its rect, not at 8
        assert_eq!(
            place(
                (-500.0, 1060.0),
                (360.0, 300.0),
                Some((-1920.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (-680.0, 748.0)
        );
        // near that monitor's bottom-left corner (bottom nearer than left): above, pulled right to mx + 8
        assert_eq!(
            place(
                (-1900.0, 1070.0),
                (360.0, 300.0),
                Some((-1920.0, 0.0, 1920.0, 1080.0)),
                None
            ),
            (-1912.0, 758.0)
        );
        // a monitor above the primary (y from -1080): the bottom-taskbar click is measured
        // against its y-origin, so the popup opens above the click and stays on that monitor
        assert_eq!(
            place(
                (500.0, -20.0),
                (360.0, 300.0),
                Some((0.0, -1080.0, 1920.0, 1080.0)),
                None
            ),
            (320.0, -332.0)
        );
        // top taskbar on that upper monitor: no room above there, so below the click
        assert_eq!(
            place(
                (500.0, -1070.0),
                (360.0, 300.0),
                Some((0.0, -1080.0, 1920.0, 1080.0)),
                None
            ),
            (320.0, -1058.0)
        );
    }

    #[test]
    fn place_beside_the_taskbar_using_the_work_area() {
        let m = Some((0.0, 0.0, 1920.0, 1080.0));
        let size = (360.0, 300.0);
        // bottom taskbar (48 tall): the popup stays above it, not over its top 12 points
        assert_eq!(
            place((1700.0, 1056.0), size, m, Some((0.0, 0.0, 1920.0, 1032.0))),
            (1520.0, 724.0)
        );
        // left taskbar: to the right of the click, clear of the bar
        assert_eq!(
            place((24.0, 900.0), size, m, Some((48.0, 0.0, 1872.0, 1080.0))),
            (56.0, 750.0)
        );
        // right taskbar: to the left of the click, clear of the bar
        assert_eq!(
            place((1896.0, 900.0), size, m, Some((0.0, 0.0, 1872.0, 1080.0))),
            (1504.0, 750.0)
        );
        // top taskbar: below
        assert_eq!(
            place((1700.0, 24.0), size, m, Some((0.0, 48.0, 1920.0, 1032.0))),
            (1520.0, 56.0)
        );
        // auto-hide (work area = monitor): the nearest edge decides
        assert_eq!(place((1700.0, 1075.0), size, m, m), (1520.0, 763.0));
        assert_eq!(place((5.0, 600.0), size, m, m), (17.0, 450.0));
        assert_eq!(place((1915.0, 600.0), size, m, m), (1543.0, 450.0));
        // a popup taller than the work area pins to its top instead of going off-screen
        assert_eq!(
            place(
                (1700.0, 1056.0),
                (360.0, 2000.0),
                m,
                Some((0.0, 0.0, 1920.0, 1032.0))
            ),
            (1520.0, 8.0)
        );
        // half-open edges: a click exactly on the work area's right/bottom edge is outside it
        // (beside the taskbar), not inside; a click on the monitor's right edge is not on it
        assert_eq!(
            place((1872.0, 1000.0), size, m, Some((0.0, 0.0, 1872.0, 1080.0))),
            (1500.0, 772.0) // left_of, clamped into the work area
        );
        assert_eq!(place((1920.0, 500.0), size, m, m), (1740.0, 188.0)); // not on this monitor: unclamped above the click
    }

    #[test]
    fn parse_wrong_typed_fields_are_the_default() {
        // every field of a type it isn't: the default, not a panic or a half-read value
        let c = parse(
            r#"{"names": ["a"], "order": {"a": 1}, "hidden": "Kiro", "refresh_minutes": 2.5, "pin_tip_dismissed": "yes"}"#,
        );
        assert_eq!(c, Config::default());
        // a document that isn't an object is all defaults too
        for text in ["[1,2]", "null", "5", "\"x\"", "true"] {
            assert_eq!(parse(text), Config::default(), "{text:?}");
        }
        // an interval that is no whole number of minutes: the default 5
        for v in ["true", "null", "1e400", "18446744073709551616", "[5]"] {
            assert_eq!(
                parse(&format!(r#"{{"refresh_minutes": {v}}}"#)).refresh_minutes,
                5,
                "{v}"
            );
        }
    }

    #[test]
    fn tooltip_edge_lengths() {
        // 125 letters + an emoji = 127 units: fits as it is
        let fits = format!("{}😀", "x".repeat(125));
        assert_eq!(tooltip(Some(fits.clone())), fits);
        // one unit more: the emoji goes whole (a lone half of it would show as a box)
        let t = tooltip(Some(format!("{}😀{}", "x".repeat(126), "y".repeat(10))));
        assert_eq!(t, format!("{}…", "x".repeat(126)));
        assert_eq!(t.encode_utf16().count(), 127);
        // an empty line stays empty
        assert_eq!(tooltip(Some(String::new())), "");
    }

    #[test]
    fn place_without_a_usable_monitor() {
        let size = (360.0, 300.0);
        // no monitor rect: the work area is unknown too, so the unclamped spot above the click
        assert_eq!(place((500.0, 1060.0), size, None, None), (320.0, 748.0));
        assert_eq!(
            place(
                (500.0, 1060.0),
                size,
                None,
                Some((0.0, 0.0, 1920.0, 1032.0))
            ),
            (320.0, 748.0)
        );
        // a rect with no area is not a monitor the click can be on
        assert_eq!(
            place(
                (0.0, 0.0),
                size,
                Some((0.0, 0.0, 0.0, 0.0)),
                Some((0.0, 0.0, 0.0, 0.0))
            ),
            (-180.0, -312.0)
        );
        assert_eq!(
            place(
                (500.0, 1060.0),
                size,
                Some((0.0, 0.0, -1920.0, -1080.0)),
                None
            ),
            (320.0, 748.0)
        );
    }

    #[test]
    fn place_sweep_8_inside_the_work_area_clear_of_a_taskbar_click() {
        // monitor rect × taskbar side × popup size, clicks on a grid plus 1 point either side of
        // every edge of the monitor and the work area (points are fractional at 125 %/150 % scale,
        // so the grid steps are too)
        let monitors = [
            (0.0, 0.0, 1920.0, 1080.0),
            (-1920.0, 0.0, 1920.0, 1080.0),
            (0.0, -1080.0, 1920.0, 1080.0),
            (-2560.0, 0.0, 1440.0, 900.0),
            (0.0, 0.0, 1080.0, 1920.0),
            (0.0, 0.0, 1366.0, 768.0),
            (0.0, 0.0, 200.0, 200.0),
        ];
        let mut cases = 0u32;
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        for &(mx, my, mw, mh) in &monitors {
            for &(bar, side) in &[
                (0.0, "none"),
                (40.0, "bottom"),
                (48.0, "bottom"),
                (60.0, "top"),
                (48.0, "left"),
                (62.0, "right"),
            ] {
                let (ax, ay, aw, ah) = match side {
                    "none" => (mx, my, mw, mh),
                    "bottom" => (mx, my, mw, mh - bar),
                    "top" => (mx, my + bar, mw, mh - bar),
                    "left" => (mx + bar, my, mw - bar, mh),
                    _ => (mx, my, mw - bar, mh),
                };
                for &(w, h) in &[
                    (120.0, 80.0),
                    (360.0, 300.0),
                    (372.5, 301.5),
                    (700.0, 500.0),
                    (2000.0, 300.0),
                ] {
                    let (fits_x, fits_y) = (w <= aw - 16.0, h <= ah - 16.0);
                    let mut clicks = vec![];
                    let mut row = 0.0;
                    let mut cy = my - 3.0;
                    while cy <= my + mh + 3.0 {
                        let mut cx = mx - 3.0 + row;
                        while cx <= mx + mw + 3.0 {
                            clicks.push((cx, cy));
                            cx += 47.3;
                        }
                        cy += 41.7;
                        row += 7.1; // each row starts a little further in
                    }
                    for ex in [mx, ax, ax + aw, mx + mw] {
                        for ey in [my, ay, ay + ah, my + mh] {
                            for d in [-1.0, 0.0, 1.0] {
                                clicks.extend([(ex + d, ey), (ex, ey + d), (ex + d, ey + d)]);
                            }
                        }
                    }
                    for (cx, cy) in clicks {
                        let (x, y) = place(
                            (cx, cy),
                            (w, h),
                            Some((mx, my, mw, mh)),
                            Some((ax, ay, aw, ah)),
                        );
                        cases += 1;
                        let at = format!(
                            "{side} bar {bar}, monitor {mx},{my} {mw}x{mh}, popup {w}x{h}, click {cx},{cy} -> {x},{y}"
                        );
                        assert!(x.is_finite() && y.is_finite(), "{at}");
                        // off the monitor: the unclamped spot above the click
                        if !(cx >= mx && cx < mx + mw && cy >= my && cy < my + mh) {
                            assert_eq!(
                                (x, y),
                                (cx - w / 2.0, cy - h - 12.0),
                                "off the monitor: {at}"
                            );
                            continue;
                        }
                        // 8 inside the work area where the popup fits, pinned to that margin where
                        // it doesn't
                        let fit_x = |v: f32| v.clamp(ax + 8.0, (ax + aw - w - 8.0).max(ax + 8.0));
                        let fit_y = |v: f32| v.clamp(ay + 8.0, (ay + ah - h - 8.0).max(ay + 8.0));
                        assert!(
                            near(x, fit_x(x)) && near(y, fit_y(y)),
                            "not inside the work area: {at}"
                        );
                        if cy >= ay && cy < ay + ah && cx >= ax && cx < ax + aw {
                            continue; // inside the work area (an auto-hidden taskbar): no strip to be clear of
                        }
                        // A click on the taskbar's strip: where the popup fits on the strip's axis it
                        // sits at least 8 from the click on that axis (12, until the work area's edge
                        // holds it back), and is centred on the click the other way.
                        let (clear, centred) = match side {
                            "bottom" if fits_y => (cy - (y + h), near(x, fit_x(cx - w / 2.0))),
                            "top" if fits_y => (y - cy, near(x, fit_x(cx - w / 2.0))),
                            "left" if fits_x => (x - cx, near(y, fit_y(cy - h / 2.0))),
                            "right" if fits_x => (cx - (x + w), near(y, fit_y(cy - h / 2.0))),
                            _ => continue,
                        };
                        assert!(clear >= 8.0 - 0.01, "not clear of the click: {at}");
                        assert!(centred, "not centred on the click: {at}");
                    }
                }
            }
        }
        assert!(cases > 100_000, "{cases}");
    }
}
