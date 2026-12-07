//! The tray's own settings: `~/.config/leftovers/tray.json` (under the user profile on Windows),
//! read again on every refresh so edits apply without a restart.

use serde_json::{Map, Value};
use std::path::PathBuf;

/// What a fresh `tray.json` looks like (written by the tray's "Edit names…" menu item).
pub const TEMPLATE: &str = r#"{
  "names": {
    "Claude|you@example.com": "Claude Uni"
  },
  "order": [],
  "hidden": []
}
"#;

#[derive(Debug, Default, PartialEq)]
pub struct Config {
    /// `{"<provider>|<account>": "Name"}`, the widget's `accountNames`.
    pub names: Map<String, Value>,
    /// Providers listed first, in this order; the rest A–Z (the widget's `providerOrder`).
    pub order: Vec<String>,
    /// Providers not fetched or shown (the widget's unticked ones).
    pub hidden: Vec<String>,
}

pub fn path() -> PathBuf {
    PathBuf::from(leftovers::home())
        .join(".config")
        .join("leftovers")
        .join("tray.json")
}

/// Tolerant, like names.js `parse`: a missing file, bad JSON or a wrong-typed field is just empty.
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
    }
}

pub fn load() -> Config {
    parse(&std::fs::read_to_string(path()).unwrap_or_default())
}

/// The tray tooltip: the best-pick line, cut to the 127 characters a Windows tooltip holds.
pub fn tooltip(line: Option<String>) -> String {
    let s = line.unwrap_or_else(|| "Leftovers: nothing to rank yet".into());
    if s.chars().count() > 127 {
        s.chars().take(126).chain(std::iter::once('…')).collect()
    } else {
        s
    }
}

/// Top-left corner for the popup, in points: centred on the click and above it (taskbar at the
/// bottom), or below it when there's no room above. Kept 8 points inside the monitor when the
/// click is on it; a click past its right edge (a second monitor) is left unclamped.
pub fn place(click: (f32, f32), size: (f32, f32), monitor: Option<(f32, f32)>) -> (f32, f32) {
    let (w, h) = size;
    let mut x = click.0 - w / 2.0;
    if let Some((mw, _)) = monitor.filter(|(mw, _)| click.0 <= *mw) {
        x = x.min(mw - w - 8.0);
    }
    let y = if click.1 > h + 20.0 {
        click.1 - h - 12.0
    } else {
        click.1 + 12.0
    };
    (x.max(8.0), y)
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
        let c = parse(TEMPLATE);
        assert_eq!(c.names["Claude|you@example.com"], "Claude Uni");
        assert!(c.order.is_empty() && c.hidden.is_empty());
        assert!(
            path().ends_with(".config/leftovers/tray.json")
                || path().ends_with(r".config\leftovers\tray.json")
        );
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
        assert!(t.ends_with('…'));
        assert_eq!(tooltip(Some("x".repeat(127))), "x".repeat(127));
    }

    #[test]
    fn place_above_or_below_the_click() {
        // bottom taskbar: above the click, centred
        assert_eq!(
            place((500.0, 1060.0), (360.0, 300.0), Some((1920.0, 1080.0))),
            (320.0, 748.0)
        );
        // near the right edge: pulled back onto the monitor
        assert_eq!(
            place((1900.0, 1060.0), (360.0, 300.0), Some((1920.0, 1080.0))),
            (1552.0, 748.0)
        );
        // top taskbar: no room above, so below
        assert_eq!(
            place((100.0, 10.0), (360.0, 300.0), Some((1920.0, 1080.0))),
            (8.0, 22.0)
        );
        // a click on a second monitor to the right isn't clamped to the first one
        assert_eq!(
            place((2500.0, 1060.0), (360.0, 300.0), Some((1920.0, 1080.0))),
            (2320.0, 748.0)
        );
    }
}
