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

pub fn save(cfg: &Config) -> std::io::Result<()> {
    save_to(&path(), cfg)
}

/// Write the config to `path` via a sibling `.tmp` file, creating parent directories as needed.
pub fn save_to(path: &std::path::Path, cfg: &Config) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(".tmp");
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, to_json(cfg))?;
    std::fs::rename(tmp, path)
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

/// Top-left corner for the popup, in points: centred on the click and above it (taskbar at the
/// bottom), or below it when there's no room above. `monitor` is the clicked monitor's rect
/// (x, y, w, h) in screen points — monitors left of the primary sit at negative x — and the
/// popup is kept 8 points inside it; a click outside every monitor is left unclamped.
pub fn place(
    click: (f32, f32),
    size: (f32, f32),
    monitor: Option<(f32, f32, f32, f32)>,
) -> (f32, f32) {
    let (w, h) = size;
    let mut x = click.0 - w / 2.0;
    if let Some((mx, _, mw, _)) =
        monitor.filter(|(mx, _, mw, _)| click.0 >= *mx && click.0 <= mx + mw)
    {
        x = x.clamp(mx + 8.0, (mx + mw - w - 8.0).max(mx + 8.0));
    }
    let y = if click.1 > h + 20.0 {
        click.1 - h - 12.0
    } else {
        click.1 + 12.0
    };
    (x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!dir.join("a/b/tray.json.tmp").exists(), "no .tmp left");
        let missing = dir.join("a/b/missing.json");
        assert_eq!(load_from(&missing), Config::default());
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
                Some((0.0, 0.0, 1920.0, 1080.0))
            ),
            (320.0, 748.0)
        );
        // near the right edge: pulled back onto the monitor
        assert_eq!(
            place(
                (1900.0, 1060.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0))
            ),
            (1552.0, 748.0)
        );
        // top taskbar: no room above, so below
        assert_eq!(
            place(
                (100.0, 10.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0))
            ),
            (8.0, 22.0)
        );
        // a click on a second monitor to the right isn't clamped to the first one
        assert_eq!(
            place(
                (2500.0, 1060.0),
                (360.0, 300.0),
                Some((0.0, 0.0, 1920.0, 1080.0))
            ),
            (2320.0, 748.0)
        );
        // a monitor left of the primary sits at negative x: clamp inside its rect, not at 8
        assert_eq!(
            place(
                (-500.0, 1060.0),
                (360.0, 300.0),
                Some((-1920.0, 0.0, 1920.0, 1080.0))
            ),
            (-680.0, 748.0)
        );
        // near that monitor's left edge: pulled right to mx + 8
        assert_eq!(
            place(
                (-1910.0, 1060.0),
                (360.0, 300.0),
                Some((-1920.0, 0.0, 1920.0, 1080.0))
            ),
            (-1912.0, 748.0)
        );
    }
}
