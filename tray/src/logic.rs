//! Platform-free logic for the tray app, ported from the Plasma widget's JS:
//! `package/contents/ui/pace.js`, `bestpick.js`, `names.js`, `order.js`, plus
//! `bestPickText()` and `groups` from `package/contents/ui/main.qml`. Times are epoch seconds.

use serde_json::Value;

/// The names map: the parsed `accountNames` config object.
type Map = serde_json::Map<String, Value>;

// --- pace.js ---------------------------------------------------------------

/// Fraction of the reset window already elapsed, clamped to 0..=1. `None` when
/// the reset or the window length is missing/invalid, or the reset has passed
/// (the numbers are stale until the next fetch, so no marker is drawn).
pub fn elapsed(resets: Option<f64>, window: Option<f64>, now: f64) -> Option<f64> {
    let resets = resets.filter(|r| r.is_finite())?;
    let window = window.filter(|w| w.is_finite() && *w > 0.0)?;
    if resets <= now {
        return None;
    }
    Some((1.0 - (resets - now) / window).clamp(0.0, 1.0))
}

/// Where the marker sits, as a fraction of the bar width from the left edge
/// (the fill uses the "% left" scale, so even pace leaves `1 - elapsed` filled).
pub fn marker(resets: Option<f64>, window: Option<f64>, now: f64) -> Option<f64> {
    elapsed(resets, window, now).map(|e| 1.0 - e)
}

/// "under" / "on" / "over": used vs elapsed*100 with a margin of a few points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Under,
    On,
    Over,
}

/// `Pace.state(..., margin)` — the public `pace()` fixes the JS default margin of 3.
fn state(
    used: Option<f64>,
    resets: Option<f64>,
    window: Option<f64>,
    now: f64,
    margin: f64,
) -> Option<Pace> {
    let e = elapsed(resets, window, now)?;
    let used = used.filter(|u| u.is_finite())?;
    if used < e * 100.0 - margin {
        Some(Pace::Under)
    } else if used > e * 100.0 + margin {
        Some(Pace::Over)
    } else {
        Some(Pace::On)
    }
}

/// `Pace.state(used, resets, window, now)` with the JS default margin of 3.
pub fn pace(used: Option<f64>, resets: Option<f64>, window: Option<f64>, now: f64) -> Option<Pace> {
    state(used, resets, window, now, 3.0)
}

// --- bestpick.js -----------------------------------------------------------

/// The "best pick": the winning limit's row, as `BestPick.pick` returns it
/// (`index` = its row in `providers`, so the account label can match by
/// identity even when two rows share an email).
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub provider: String,
    pub account: String,
    pub index: usize,
    pub name: String,
    pub used: f64,
    pub resets: Option<f64>,
}

/// A rankable row: one per provider, its tightest limit. `rn` is the reset used
/// for ranking, `f64::INFINITY` = none.
struct Row {
    provider: String,
    account: String,
    index: usize,
    name: String,
    used: f64,
    rn: f64,
}

pub fn pick(providers: &[Value], now: f64) -> Option<Pick> {
    let mut rows: Vec<Row> = Vec::new();
    for (i, p) in providers.iter().enumerate() {
        if truthy_field(p, "error") || truthy_field(p, "stale") {
            continue;
        }
        // Per provider the tightest (highest-used) limit is picked first.
        let mut tightest: Option<(String, f64, f64)> = None; // name, used, rn
        if let Some(limits) = p.get("limits").and_then(Value::as_array) {
            for l in limits {
                if truthy_field(l, "extra") {
                    continue;
                }
                let Some(raw_used) = l.get("used").and_then(Value::as_f64) else {
                    continue; // no measurement to rank (e.g. OpenCode's percent null)
                };
                if !raw_used.is_finite() {
                    continue;
                }
                let reset = reset_of(l);
                // A reset that already passed counts as unused (0 used), but it must not win a
                // used-tie over a limit that still has a future reset: that passed row scores 0.
                let passed = reset.is_some_and(|r| r <= now);
                let rn = if passed {
                    f64::INFINITY
                } else {
                    reset.unwrap_or(f64::INFINITY)
                };
                let used = if passed { 0.0 } else { raw_used };
                let name = field_str(l, "name");
                let replace = match &tightest {
                    None => true,
                    Some((_, tu, trn)) => used > *tu || (used == *tu && rn < *trn),
                };
                if replace {
                    tightest = Some((name, used, rn));
                }
            }
        }
        if let Some((name, used, rn)) = tightest {
            rows.push(Row {
                provider: field_str(p, "name"),
                account: field_str(p, "account"),
                index: i,
                name,
                used,
                rn,
            });
        }
    }
    if rows.is_empty() {
        return None;
    }
    // "use it or lose it": among limits with at least 10% left, the highest burn
    // rate (% left / hours to reset) wins; ties go to the sooner reset, then to
    // the lower used.
    let mut best: Option<(usize, f64)> = None; // row index, score
    for (ri, r) in rows.iter().enumerate() {
        if r.used > 90.0 {
            continue; // under 10% left: no real room
        }
        let hours = if r.rn == f64::INFINITY || r.rn <= now {
            0.0
        } else {
            (r.rn - now) / 3600.0
        };
        let score = if hours > 0.0 {
            (100.0 - r.used) / hours
        } else {
            0.0
        };
        let replace = match &best {
            None => true,
            Some((bi, bs)) => {
                let b = &rows[*bi];
                score > *bs
                    || (score == *bs && r.rn < b.rn)
                    || (score == *bs && r.rn == b.rn && r.used < b.used)
            }
        };
        if replace {
            best = Some((ri, score));
        }
    }
    if let Some((bi, _)) = best.filter(|(_, s)| *s > 0.0) {
        return Some(finish(&rows[bi]));
    }
    // Fallback (no 10% room anywhere, or only score-0 candidates): the old rule —
    // lowest % used wins, ties to the soonest reset (no reset at all = last).
    let mut old = &rows[0];
    for r in &rows[1..] {
        if r.used < old.used || (r.used == old.used && r.rn < old.rn) {
            old = r;
        }
    }
    Some(finish(old))
}

fn finish(r: &Row) -> Pick {
    Pick {
        provider: r.provider.clone(),
        account: r.account.clone(),
        index: r.index,
        name: r.name.clone(),
        used: r.used,
        resets: if r.rn == f64::INFINITY {
            None
        } else {
            Some(r.rn)
        },
    }
}

/// A compact duration like Bar.qml's reset labels: "2d 3h", "5h 12m", "12m"
/// ("1m" at least).
pub fn fmt_dur(secs: f64) -> String {
    let d = (secs / 86400.0).floor();
    let h = (secs % 86400.0 / 3600.0).floor();
    let m = (secs % 3600.0 / 60.0).floor();
    if d != 0.0 {
        format!("{d}d {h}h")
    } else if h != 0.0 {
        format!("{h}h {m}m")
    } else {
        format!("{}m", m.max(1.0))
    }
}

/// The line under an account whose fetch failed: the error, and how old the cached numbers are
/// (the helper's `fetched`; a cache entry from before it existed has none).
pub fn cached_note(p: &Value, now: f64) -> String {
    let error = field_str(p, "error");
    if p["limits"].as_array().is_none_or(Vec::is_empty) {
        return error;
    }
    let age = match p["fetched"].as_f64().filter(|f| *f != 0.0) {
        Some(f) => format!(", {} old", fmt_dur((now - f).max(0.0))),
        None => String::new(),
    };
    format!("last known numbers{age} · {error}")
}

/// No network: no provider answered this refresh, and at least one timed out, couldn't connect,
/// or is only a Codex session-log fallback. An HTTP error such as a 429 is an answer, and so is a
/// live usage-page result stored as an error. Those must not be retried every minute. An expired
/// login is not an answer. The refresher then tries again after a minute (Wi-Fi is often not back
/// yet right after waking). A `reused` row says nothing about the network: the helper printed it
/// without asking.
fn network_fail(p: &Value) -> bool {
    matches!(
        p["error"].as_str(),
        Some("couldn't connect" | "timed out" | "fx timed out")
    )
}

fn answered(p: &Value) -> bool {
    if truthy_field(p, "stale") {
        return truthy_field(p, "answered");
    }
    if truthy_field(p, "reused") {
        return false;
    }
    let Some(e) = p["error"].as_str().filter(|e| !e.is_empty()) else {
        return true;
    };
    e.starts_with("HTTP Error")
        || e == "no active plan"
        || e == "nothing used yet this week, or no active plan"
        || e.contains(" changed its usage page (no ")
}

pub fn offline(providers: &[Value]) -> bool {
    !providers.is_empty()
        && !providers.iter().any(answered)
        && providers.iter().any(|p| network_fail(p) || truthy_field(p, "offline"))
}

/// `refreshDue`'s last rule: when the first rate-limited account may be asked again. Worth a
/// refresh then.
pub fn next_ask(providers: &[Value]) -> Option<f64> {
    providers.iter().filter_map(|p| p["next_ask"].as_f64()).min_by(f64::total_cmp)
}

/// An account's banked free resets: "🎟 1", or "🎟 1?" from an old read (it may have been used
/// since; every row is one after a refresh that `failed` as a whole). "" = none.
pub fn tickets_text(p: &Value, failed: bool) -> String {
    match banked(p) {
        0 => String::new(),
        n => format!("🎟 {n}{}", if failed { "?" } else { unsure(p) }),
    }
}

fn banked(p: &Value) -> i64 {
    p["tickets"].as_i64().unwrap_or(0).max(0)
}

/// "?" when the row's numbers aren't from this refresh.
fn unsure(p: &Value) -> &'static str {
    if truthy_field(p, "error") || truthy_field(p, "stale") { "?" } else { "" }
}

// --- names.js (read-only: the tray reads names from a config file) ----------

/// The name for an account, or "" when it has none (or no account string to key
/// by). A value that is not a string, or blank after trim, counts as no name.
pub fn lookup(names: &Map, provider: &str, account: &str) -> String {
    if account.is_empty() {
        return String::new();
    }
    let key = format!("{provider}|{account}");
    match names.get(&key) {
        Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
        _ => String::new(),
    }
}

/// The best-pick line's account label: the custom name when set (in place of
/// "<provider> k/n"), else the provider with its position when it has several
/// accounts.
pub fn best_pick_label(names: &Map, best: &Pick, k: usize, n: usize) -> String {
    let nm = lookup(names, &best.provider, &best.account);
    if !nm.is_empty() {
        return nm;
    }
    let provider = &best.provider;
    if n > 1 {
        format!("{provider} {k}/{n}")
    } else {
        provider.clone()
    }
}

// --- order.js --------------------------------------------------------------

/// Names in `saved` come first, in that order; the rest follow A-Z
/// (case-insensitive). Unknown saved names are ignored. Stable sort.
pub fn sorted(names: &[String], saved: &[String]) -> Vec<String> {
    let pos = |n: &str| {
        saved
            .iter()
            .position(|s| s.as_str() == n)
            .unwrap_or(usize::MAX)
    };
    let mut out = names.to_vec();
    out.sort_by_key(|a| (pos(a), a.to_lowercase()));
    out
}

// --- main.qml --------------------------------------------------------------

/// The providers a config shows: rows whose provider is in `hidden` are dropped. The helper's
/// `--skip` already keeps them out of a fresh fetch; this also filters a fetch that was in
/// flight when the hidden list changed, so it can't restore a hidden provider to the popup or
/// the tooltip.
pub fn shown(providers: &[Value], hidden: &[String]) -> Vec<Value> {
    providers
        .iter()
        .filter(|p| !hidden.iter().any(|h| field_str(p, "name") == *h))
        .cloned()
        .collect()
}

/// One section per provider; `accounts` are indices into `providers`, in input
/// order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub accounts: Vec<usize>,
}

/// main.qml's `groups`: one group per provider name (input order), then sorted
/// with `sorted()` by the saved provider order.
pub fn groups(providers: &[Value], saved_order: &[String]) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for (i, p) in providers.iter().enumerate() {
        let name = field_str(p, "name");
        match out.iter_mut().find(|g| g.name == name) {
            Some(g) => g.accounts.push(i),
            None => out.push(Group {
                name,
                accounts: vec![i],
            }),
        }
    }
    let names: Vec<String> = out.iter().map(|g| g.name.clone()).collect();
    let rank = sorted(&names, saved_order);
    out.sort_by(|a, b| {
        let pa = rank.iter().position(|r| r == &a.name).unwrap_or(usize::MAX);
        let pb = rank.iter().position(|r| r == &b.name).unwrap_or(usize::MAX);
        pa.cmp(&pb)
    });
    out
}

/// main.qml's `bestPickText()` (with `failure` treated as "", so the caller hides
/// the line on a failed refresh): `None` where the JS returns "". `now` is epoch
/// seconds, like `pick`.
pub fn best_pick_line(
    providers: &[Value],
    names: &Map,
    saved_order: &[String],
    now: f64,
) -> Option<String> {
    let best = pick(providers, now)?;
    let gs = groups(providers, saved_order);
    let g = gs.iter().find(|g| g.name == best.provider);
    let n = g.map_or(1, |g| g.accounts.len());
    // k = 1-based position of best.index among its group's accounts, 0 if not found.
    let k = match g {
        Some(g) if best.index < providers.len() => g
            .accounts
            .iter()
            .position(|&i| i == best.index)
            .map_or(0, |p| p + 1),
        _ => 0,
    };
    let who = best_pick_label(names, &best, k, n);
    let when = match best.resets {
        Some(r) if r != 0.0 && r > now => format!(" · resets in {}", fmt_dur(r - now)),
        _ => String::new(),
    };
    let left = (100.0 - best.used).max(0.0);
    // JS Math.round rounds .5 toward +inf; f64::round rounds half away from zero, hence this form.
    let rounded = (left + 0.5).floor();
    let name = &best.name;
    Some(format!(
        "Best pick: {who} · {rounded}% left on {name}{when}"
    ))
}

/// "🎟 N reset(s)" when any shown account has free resets banked, summed over accounts
/// (the panel shows the count per account, on its first bar), else "". One count from an old
/// read makes the sum unsure too.
pub fn tickets_note(providers: &[Value]) -> String {
    // A session log can update usage but never the ticket count. Compare the
    // cached ticket times separately, always preferring a live reading.
    let rank = |p: &Value| {
        let live = !truthy_field(p, "error") && !truthy_field(p, "stale") && !truthy_field(p, "reused");
        let fetched = p["tickets_fetched"].as_f64().or_else(|| p["fetched"].as_f64());
        (live, fetched)
    };
    let mut best: Vec<(String, String, &Value)> = vec![];
    for p in providers {
        if !matches!(p["tickets"].as_i64(), Some(0..)) {
            continue;
        }
        let who = {
            let tag = field_str(p, "who");
            if tag.is_empty() { field_str(p, "account") } else { tag }
        };
        let name = field_str(p, "name");
        if !who.is_empty() {
            if let Some((_, _, saved)) = best.iter_mut().find(|(nm, id, _)| *nm == name && *id == who) {
                if rank(p) > rank(saved) {
                    *saved = p;
                }
                continue;
            }
        }
        best.push((name, who, p));
    }
    let mut total = 0i64;
    let mut old = "";
    for (_, _, p) in best {
        let n = banked(p);
        total = total.saturating_add(n);
        if n > 0 {
            old = old.max(unsure(p));
        }
    }
    match total {
        0 => String::new(),
        1 => format!("🎟 1 reset{old}"),
        _ => format!("🎟 {total} resets{old}"),
    }
}

/// The tray tooltip's line: the best-pick line with the banked resets appended, like the
/// panel's 🎟. `failed`: no recommendation from rows a failed refresh left behind, and no
/// ticket count either. `None` where the JS-era line would be "".
pub fn tooltip_line(
    providers: &[Value],
    names: &Map,
    saved_order: &[String],
    failed: bool,
    now: f64,
) -> Option<String> {
    if failed {
        return Some("Leftovers: last refresh failed".into());
    }
    let note = tickets_note(providers);
    match best_pick_line(providers, names, saved_order, now) {
        Some(l) if !note.is_empty() => Some(format!("{l} · {note}")),
        Some(l) => Some(l),
        None if !note.is_empty() => Some(format!("Leftovers: {note}")),
        None => None,
    }
}

// --- JS helpers ------------------------------------------------------------

/// JS truthiness: everything but `false`, `0`, `""` and null/undefined.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn truthy_field(v: &Value, key: &str) -> bool {
    truthy(v.get(key).unwrap_or(&Value::Null))
}

/// A reset that is not a (nonzero) number counts as absent, like a falsy JS value.
fn reset_of(l: &Value) -> Option<f64> {
    l.get("resets")
        .and_then(Value::as_f64)
        .filter(|r| *r != 0.0)
}

/// A string field, "" when missing or not a string (the JS key would be
/// "undefined", but lookup returns "" for a falsy account anyway).
fn field_str(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

// --- tests: mirrors of tests/*.qml ------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: f64 = 1_000_000.0;

    fn eq<L: PartialEq<R> + std::fmt::Debug, R: std::fmt::Debug>(got: L, want: R, what: &str) {
        assert_eq!(got, want, "{what}");
    }

    // The qml test builders: p(name, limits, extra?) / l(name, used, resets, extra?)
    fn merge(mut base: Value, extra: Value) -> Value {
        if let (Some(b), Some(e)) = (base.as_object_mut(), extra.as_object()) {
            b.extend(e.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        base
    }
    fn p(name: &str, limits: Value) -> Value {
        json!({ "name": name, "account": format!("{name}@x"), "limits": limits })
    }
    fn px(name: &str, limits: Value, extra: Value) -> Value {
        merge(p(name, limits), extra)
    }
    fn l(name: &str, used: Value, resets: Value) -> Value {
        json!({ "name": name, "used": used, "resets": resets })
    }
    fn lx(name: &str, used: Value, resets: Value, extra: Value) -> Value {
        merge(l(name, used, resets), extra)
    }
    fn pick_eq(providers: Vec<Value>, want: Option<Pick>, what: &str) {
        eq(pick(&providers, NOW), want, what);
    }
    fn a_pick(provider: &str, index: usize, name: &str, used: f64, resets: Option<f64>) -> Pick {
        Pick {
            provider: provider.to_owned(),
            account: format!("{provider}@x"),
            index,
            name: name.to_owned(),
            used,
            resets,
        }
    }

    // tests/pace.qml — a 100 s window resetting at 1100
    #[test]
    fn pace_start_of_window() {
        // now = 1000 -> elapsed 0
        eq(
            elapsed(Some(1100.0), Some(100.0), 1000.0),
            Some(0.0),
            "start: elapsed 0",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1000.0),
            Some(1.0),
            "start: marker at the right edge (a full bar is 100% left)",
        );
        eq(
            pace(Some(0.0), Some(1100.0), Some(100.0), 1000.0),
            Some(Pace::On),
            "start: 0 used is on pace",
        );
        eq(
            pace(Some(2.0), Some(1100.0), Some(100.0), 1000.0),
            Some(Pace::On),
            "start: within the 3-point margin is on pace",
        );
        eq(
            pace(Some(10.0), Some(1100.0), Some(100.0), 1000.0),
            Some(Pace::Over),
            "start: 10 used is already over pace",
        );
    }

    #[test]
    fn pace_middle_of_window() {
        // now = 1050 -> elapsed 0.5
        eq(
            elapsed(Some(1100.0), Some(100.0), 1050.0),
            Some(0.5),
            "middle: elapsed 0.5",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1050.0),
            Some(0.5),
            "middle: marker at half width",
        );
        eq(
            pace(Some(50.0), Some(1100.0), Some(100.0), 1050.0),
            Some(Pace::On),
            "middle: 50 used on pace",
        );
        eq(
            pace(Some(47.0), Some(1100.0), Some(100.0), 1050.0),
            Some(Pace::On),
            "middle: margin edge 47 is on pace",
        );
        eq(
            pace(Some(53.0), Some(1100.0), Some(100.0), 1050.0),
            Some(Pace::On),
            "middle: margin edge 53 is on pace",
        );
        eq(
            pace(Some(46.0), Some(1100.0), Some(100.0), 1050.0),
            Some(Pace::Under),
            "middle: 46 used under pace",
        );
        eq(
            pace(Some(54.0), Some(1100.0), Some(100.0), 1050.0),
            Some(Pace::Over),
            "middle: 54 used over pace",
        );
    }

    #[test]
    fn pace_near_end_of_window() {
        // now = 1075 -> elapsed 0.75
        eq(
            elapsed(Some(1100.0), Some(100.0), 1075.0),
            Some(0.75),
            "near end: elapsed 0.75",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1075.0),
            Some(0.25),
            "near end: marker at a quarter width",
        );
        eq(
            pace(Some(75.0), Some(1100.0), Some(100.0), 1075.0),
            Some(Pace::On),
            "near end: 75 used on pace",
        );
        eq(
            pace(Some(71.0), Some(1100.0), Some(100.0), 1075.0),
            Some(Pace::Under),
            "near end: 71 used under pace",
        );
        eq(
            pace(Some(79.0), Some(1100.0), Some(100.0), 1075.0),
            Some(Pace::Over),
            "near end: 79 used over pace",
        );
    }

    #[test]
    fn pace_at_and_past_the_reset() {
        // at or past the reset the window is over: no marker, no state
        eq(
            elapsed(Some(1100.0), Some(100.0), 1100.0),
            None,
            "at the reset: elapsed null",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1100.0),
            None,
            "at the reset: no marker",
        );
        eq(
            pace(Some(100.0), Some(1100.0), Some(100.0), 1100.0),
            None,
            "at the reset: no state",
        );
        eq(
            elapsed(Some(1100.0), Some(100.0), 1200.0),
            None,
            "past reset: elapsed null",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1200.0),
            None,
            "past reset: no marker",
        );
        eq(
            pace(Some(0.0), Some(1100.0), Some(100.0), 1200.0),
            None,
            "past reset: no state",
        );
    }

    #[test]
    fn pace_missing_or_invalid_window() {
        // a reset further out than the window (clock skew): clamped to elapsed 0
        eq(
            elapsed(Some(1100.0), Some(100.0), 900.0),
            Some(0.0),
            "reset beyond the window: elapsed clamped to 0",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 900.0),
            Some(1.0),
            "reset beyond the window: marker at the right edge",
        );
        // missing window / missing reset / invalid window: no marker, no state
        eq(
            elapsed(Some(1100.0), None, 1000.0),
            None,
            "no window: elapsed null",
        );
        eq(
            marker(Some(1100.0), None, 1000.0),
            None,
            "no window: no marker",
        );
        eq(
            pace(Some(50.0), Some(1100.0), None, 1000.0),
            None,
            "no window: no state",
        );
        eq(
            marker(None, Some(100.0), 1000.0),
            None,
            "no reset (credits bar): no marker",
        );
        eq(
            pace(Some(50.0), None, Some(100.0), 1000.0),
            None,
            "no reset: no state",
        );
        eq(
            marker(Some(1100.0), Some(0.0), 1000.0),
            None,
            "zero window: no marker",
        );
        eq(
            pace(Some(50.0), Some(1100.0), Some(0.0), 1000.0),
            None,
            "zero window: no state",
        );
        eq(
            pace(None, Some(1100.0), Some(100.0), 1000.0),
            None,
            "null used: no state (the marker itself still draws)",
        );
        eq(
            marker(Some(1100.0), Some(100.0), 1000.0),
            elapsed(Some(1100.0), Some(100.0), 1000.0).map(|e| 1.0 - e),
            "marker is on the fill's scale: marker = 1 - elapsed",
        );
    }

    #[test]
    fn pace_custom_margin() {
        // Pace.state(..., margin): pace() fixes the default 3
        eq(
            state(Some(10.0), Some(1100.0), Some(100.0), 1000.0, 20.0),
            Some(Pace::On),
            "custom margin 20: 10 used at the start is on pace",
        );
        eq(
            state(Some(25.0), Some(1100.0), Some(100.0), 1000.0, 20.0),
            Some(Pace::Over),
            "custom margin 20: 25 used at the start is over pace",
        );
    }

    // tests/bestpick.qml
    #[test]
    fn bestpick_no_rankable_rows() {
        pick_eq(vec![], None, "no providers -> null");
        pick_eq(vec![p("A", json!([]))], None, "no limits -> null");
        pick_eq(
            vec![p(
                "A",
                json!([lx("X", json!(100), Value::Null, json!({ "extra": true }))]),
            )],
            None,
            "only extra limits -> null",
        );
    }

    #[test]
    fn bestpick_tightest_limit_wins() {
        pick_eq(
            vec![
                p(
                    "A",
                    json!([
                        l("Weekly", json!(80), json!(NOW + 500.0)),
                        l("5h", json!(40), json!(NOW + 100.0))
                    ]),
                ),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 900.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 900.0))),
            "lowest tightest wins, row index carried",
        );
        pick_eq(
            vec![
                p(
                    "A",
                    json!([
                        l("Weekly", json!(80), json!(NOW + 500.0)),
                        l("5h", json!(90), json!(NOW + 100.0))
                    ]),
                ),
                p("B", json!([l("Monthly", json!(95), json!(NOW + 900.0))])),
            ],
            Some(a_pick("A", 0, "5h", 90.0, Some(NOW + 100.0))),
            "tightest limit of A is 5h",
        );
    }

    #[test]
    fn bestpick_error_and_stale_rows_ignored() {
        pick_eq(
            vec![
                px(
                    "A",
                    json!([l("Weekly", json!(10), Value::Null)]),
                    json!({ "error": "rate limited" }),
                ),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 900.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 900.0))),
            "errored provider ignored",
        );
        pick_eq(
            vec![
                px(
                    "Codex",
                    json!([l("Weekly", json!(10), json!(NOW - 10.0))]),
                    json!({ "stale": true }),
                ),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 900.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 900.0))),
            "stale provider ignored",
        );
        pick_eq(
            vec![px(
                "Codex",
                json!([l("Weekly", json!(10), json!(NOW + 900.0))]),
                json!({ "stale": true }),
            )],
            None,
            "only a stale provider -> null",
        );
    }

    #[test]
    fn bestpick_nonnumeric_used_skipped() {
        pick_eq(
            vec![
                p("A", json!([l("Weekly", Value::Null, Value::Null)])),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 900.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 900.0))),
            "null used ignored",
        );
        pick_eq(
            vec![p("A", json!([l("Weekly", Value::Null, Value::Null)]))],
            None,
            "only a null-used limit -> null",
        );
        pick_eq(
            vec![
                p("A", json!([l("5h", Value::Null, json!(NOW - 10.0))])),
                p("B", json!([l("Monthly", json!(60), Value::Null)])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, None)),
            "null used with passed reset still skipped",
        );
        pick_eq(
            vec![
                p(
                    "A",
                    json!([
                        l("Weekly", Value::Null, Value::Null),
                        l("5h", json!(0), Value::Null)
                    ]),
                ),
                p("B", json!([l("Monthly", json!(60), Value::Null)])),
            ],
            Some(a_pick("A", 0, "5h", 0.0, None)),
            "numeric zero is a measurement",
        );
    }

    #[test]
    fn bestpick_extra_limit_ignored() {
        pick_eq(
            vec![
                p(
                    "A",
                    json!([
                        l("Weekly", json!(50), Value::Null),
                        lx("Fable", json!(99), Value::Null, json!({ "extra": true }))
                    ]),
                ),
                p("B", json!([l("Monthly", json!(60), Value::Null)])),
            ],
            Some(a_pick("A", 0, "Weekly", 50.0, None)),
            "extra limit ignored",
        );
    }

    #[test]
    fn bestpick_passed_reset_counts_as_unused_but_scores_zero() {
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(95), json!(NOW - 10.0))])),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 900.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 900.0))),
            "passed reset scores 0: resetting limit with room wins",
        );
        pick_eq(
            vec![p("A", json!([l("Weekly", json!(95), json!(NOW - 10.0))]))],
            Some(a_pick("A", 0, "Weekly", 0.0, None)),
            "passed reset alone still wins as 0 used",
        );
        pick_eq(
            vec![
                p(
                    "Claude",
                    json!([
                        l("Session", json!(0), json!(NOW - 10.0)),
                        l("Weekly", json!(0), json!(NOW + 3600.0))
                    ]),
                ),
                p("Codex", json!([l("Weekly", json!(40), json!(NOW + 3600.0))])),
            ],
            Some(a_pick("Claude", 0, "Weekly", 0.0, Some(NOW + 3600.0))),
            "passed Session does not hide Weekly from best pick",
        );
    }

    #[test]
    fn bestpick_burn_rate_wins() {
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(50), json!(NOW + 3600.0))])),
                p(
                    "B",
                    json!([l("Monthly", json!(20), json!(NOW + 10.0 * 86400.0))]),
                ),
            ],
            Some(a_pick("A", 0, "Weekly", 50.0, Some(NOW + 3600.0))),
            "soon reset with room beats later reset with more room",
        );
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(90), json!(NOW + 3600.0))])),
                p("B", json!([l("Monthly", json!(50), json!(NOW + 86400.0))])),
            ],
            Some(a_pick("A", 0, "Weekly", 90.0, Some(NOW + 3600.0))),
            "exactly 10% left is room",
        );
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(91), json!(NOW + 60.0))])),
                p("B", json!([l("Monthly", json!(50), json!(NOW + 86400.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 50.0, Some(NOW + 86400.0))),
            "under 10% left is skipped",
        );
        pick_eq(
            vec![
                p("A", json!([l("Credits", json!(60), Value::Null)])),
                p("B", json!([l("Monthly", json!(50), json!(NOW + 86400.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 50.0, Some(NOW + 86400.0))),
            "resetting limit with room beats credits",
        );
        pick_eq(
            vec![
                p("A", json!([l("Credits", json!(60), Value::Null)])),
                p("B", json!([l("Credits", json!(80), Value::Null)])),
            ],
            Some(a_pick("A", 0, "Credits", 60.0, None)),
            "credits only: lowest used wins",
        );
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(60), json!(NOW + 7200.0))])),
                p("B", json!([l("Monthly", json!(80), json!(NOW + 3600.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 80.0, Some(NOW + 3600.0))),
            "score tie -> sooner reset",
        );
    }

    #[test]
    fn bestpick_ties() {
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(60), json!(NOW + 800.0))])),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 200.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 200.0))),
            "tie -> soonest reset",
        );
        pick_eq(
            vec![
                p("A", json!([l("Weekly", json!(60), Value::Null)])),
                p("B", json!([l("Monthly", json!(60), json!(NOW + 200.0))])),
            ],
            Some(a_pick("B", 1, "Monthly", 60.0, Some(NOW + 200.0))),
            "tie -> reset beats no reset",
        );
        pick_eq(
            vec![p(
                "A",
                json!([
                    l("Weekly", json!(60), json!(NOW + 800.0)),
                    l("5h", json!(60), json!(NOW + 100.0))
                ]),
            )],
            Some(a_pick("A", 0, "5h", 60.0, Some(NOW + 100.0))),
            "tied limits -> soonest reset",
        );
        // two rows sharing an account string (or none): the winner's own row index is carried
        let dup = |used: i64| json!({ "name": "Claude", "account": "", "limits": [l("Weekly", json!(used), Value::Null)] });
        pick_eq(
            vec![dup(80), dup(20)],
            Some(Pick {
                provider: "Claude".to_owned(),
                account: String::new(),
                index: 1,
                name: "Weekly".to_owned(),
                used: 20.0,
                resets: None,
            }),
            "duplicate account strings -> second row's index",
        );
    }

    #[test]
    fn bestpick_fmt() {
        eq(
            fmt_dur(2.0 * 86400.0 + 3.0 * 3600.0),
            "2d 3h",
            "fmt days+hours",
        );
        eq(
            fmt_dur(5.0 * 3600.0 + 12.0 * 60.0),
            "5h 12m",
            "fmt hours+minutes",
        );
        eq(fmt_dur(12.0 * 60.0), "12m", "fmt minutes");
        eq(fmt_dur(30.0), "1m", "fmt under a minute rounds up to 1m");
    }
    // tests/names.qml (lookup / bestPickLabel / end to end; parse and set are not
    // ported: the tray reads names from a config file, read-only)
    #[test]
    fn bestpick_cached_note() {
        let note = |limits: Value, extra: Value| cached_note(&px("Claude", limits, extra), NOW);
        let w = || json!([l("Weekly", json!(40), Value::Null)]);
        eq(note(w(), json!({"error": "HTTP Error 429", "fetched": NOW - 2100.0})), "last known numbers, 35m old · HTTP Error 429", "cached note with its age");
        eq(note(w(), json!({"error": "HTTP Error 429", "fetched": NOW - 90000.0})), "last known numbers, 1d 1h old · HTTP Error 429", "cached note a day old");
        eq(note(w(), json!({"error": "HTTP Error 429", "fetched": NOW + 5.0})), "last known numbers, 1m old · HTTP Error 429", "a clock set back never gives a negative age");
        eq(note(w(), json!({"error": "HTTP Error 429"})), "last known numbers · HTTP Error 429", "cached note without an age");
        eq(note(json!([]), json!({"error": "no active plan", "fetched": NOW - 2100.0})), "no active plan", "no numbers -> just the error");
    }

    #[test]
    fn bestpick_offline() {
        let down = || json!({"error": "couldn't connect"});
        let w = || json!([l("Weekly", json!(4), Value::Null)]);
        let rows = [px("A", json!([]), down()), px("Codex", w(), json!({"stale": true})), px("B", json!([]), json!({"error": "updates after next hermes use"}))];
        eq(offline(&rows), true, "offline");
        eq(offline(&[px("A", json!([]), down()), p("B", w())]), false, "one provider answered: online");
        eq(offline(&[px("A", json!([]), down()), px("Codex", w(), json!({"stale":true, "answered":true}))]), false, "a fallback after an HTTP reply blocks a quick retry");
        eq(offline(&[px("A", json!([]), json!({"error": "HTTP Error 429: Too Many Requests"}))]), false, "rate limited is not offline");
        eq(offline(&[px("A", json!([]), down()), px("Claude", json!([]), json!({"error": "HTTP Error 429: Too Many Requests", "next_ask": 100}))]), false, "a 429 is an answer: don't retry it every minute");
        eq(offline(&[px("A", json!([]), down()), px("Claude", w(), json!({"error": "HTTP Error 429: Too Many Requests", "next_ask": 100, "reused": true}))]), true, "a 429 from before is no sign of a network");
        eq(offline(&[px("A", json!([]), down()), px("Claude", w(), json!({"reused": true}))]), true, "nor is a read from before a quick reboot");
        eq(offline(&[]), false, "no providers is not offline");
        eq(
            offline(&[
                px("A", json!([]), json!({"error": "timed out"})),
                px("B", json!([]), json!({"error": "timed out"})),
            ]),
            true,
            "all timeouts are offline",
        );
        eq(
            offline(&[
                px(
                    "Grok Build",
                    json!([]),
                    json!({"error": "nothing used yet this week, or no active plan"}),
                ),
                px("A", json!([]), down()),
            ]),
            false,
            "a live Grok answer is not offline",
        );
        eq(
            offline(&[px("Codex", w(), json!({"stale": true}))]),
            false,
            "Codex fallback after a 429 is not offline",
        );
        eq(
            offline(&[px("Codex", w(), json!({"stale": true, "offline": true}))]),
            true,
            "Codex fallback after a connect failure is offline",
        );
        eq(
            offline(&[
                px("A", json!([]), down()),
                px("B", json!([]), json!({"error": "unexpected value in the reply"})),
            ]),
            true,
            "a damaged local login is not a live answer",
        );
        eq(
            offline(&[
                px("A", json!([]), down()),
                px("Codex", json!([]), json!({"error": "missing or invalid access_token in saved login"})),
            ]),
            true,
            "a missing login field is not a live answer",
        );
    }

    #[test]
    fn bestpick_next_ask() {
        let rows = [p("B", json!([])), px("Claude", json!([]), json!({"next_ask": 300})), px("Claude", json!([]), json!({"next_ask": 100}))];
        eq(next_ask(&rows), Some(100.0), "the first account that may be asked again");
        eq(next_ask(&rows[..1]), None, "no account is rate-limited");
    }

    #[test]
    fn bestpick_tickets_text() {
        let text = |extra: Value| tickets_text(&px("Claude", json!([]), extra), false);
        eq(text(json!({"tickets": 2})), "🎟 2", "live");
        eq(text(json!({"tickets": 2, "error": "x"})), "🎟 2?", "tickets from an old read get a ?");
        eq(text(json!({"tickets": 1, "stale": true})), "🎟 1?", "so do the session log's");
        eq(text(json!({"tickets": 0, "error": "x"})), "", "none");
        eq(text(json!({})), "", "no count");
        eq(tickets_text(&px("Claude", json!([]), json!({"tickets": 1})), true), "🎟 1?", "all rows are old when the whole refresh failed");
    }

    #[test]
    fn names_lookup() {
        let names: Map =
            serde_json::from_str(r#"{"Claude|uni@x": "Uni", "Claude|empty@x": "  "}"#).unwrap();
        eq(lookup(&names, "Claude", "uni@x"), "Uni", "named account");
        eq(
            lookup(&names, "Claude", "work@x"),
            "",
            "unnamed account -> empty",
        );
        eq(
            lookup(&names, "Claude", ""),
            "",
            "no account string -> empty",
        );
        eq(
            lookup(&names, "Codex", "uni@x"),
            "",
            "other provider's key doesn't match",
        );
        eq(
            lookup(&names, "Claude", "empty@x"),
            "",
            "blank name counts as unnamed",
        );
        let non_string: Map = serde_json::from_str(r#"{"Claude|n@x": 5}"#).unwrap();
        eq(
            lookup(&non_string, "Claude", "n@x"),
            "",
            "non-string value counts as no name",
        );
    }

    #[test]
    fn names_best_pick_label() {
        let best = Pick {
            provider: "Claude".to_owned(),
            account: "uni@x".to_owned(),
            index: 0,
            name: "Weekly".to_owned(),
            used: 16.0,
            resets: None,
        };
        let two: Map = serde_json::from_str(r#"{"Claude|uni@x": "Uni"}"#).unwrap();
        let empty = Map::new();
        eq(
            best_pick_label(&two, &best, 1, 2),
            "Uni",
            "named multi-account best pick shows the name",
        );
        eq(
            best_pick_label(&empty, &best, 1, 2),
            "Claude 1/2",
            "unnamed multi-account keeps k/n",
        );
        eq(
            best_pick_label(&empty, &best, 1, 1),
            "Claude",
            "single unnamed account shows just the provider",
        );
        eq(
            best_pick_label(&two, &best, 1, 1),
            "Uni",
            "single named account shows the name",
        );
        let no_account = Pick {
            account: String::new(),
            ..best
        };
        eq(
            best_pick_label(&two, &no_account, 1, 2),
            "Claude 1/2",
            "row without account string falls back to k/n even with names stored",
        );
    }

    #[test]
    fn names_end_to_end_with_picker() {
        let two: Map = serde_json::from_str(r#"{"Claude|uni@x": "Uni"}"#).unwrap();
        let rows = vec![
            json!({ "name": "Claude", "account": "work@x", "limits": [l("Weekly", json!(80), json!(NOW + 500.0))] }),
            json!({ "name": "Claude", "account": "uni@x", "limits": [l("Weekly", json!(16), json!(NOW + 900.0))] }),
        ];
        let picked = pick(&rows, NOW).unwrap();
        eq(picked.index, 1, "picker picks the second row");
        eq(
            best_pick_label(&two, &picked, picked.index + 1, 2),
            "Uni",
            "best pick line would read: Best pick: Uni",
        );
    }

    // tests/order.qml
    #[test]
    fn order_sorted() {
        let n = vec![
            "Kiro".to_owned(),
            "fx".to_owned(),
            "Claude".to_owned(),
            "Nous".to_owned(),
            "Codex".to_owned(),
        ];
        eq(
            sorted(&n, &[]),
            vec!["Claude", "Codex", "fx", "Kiro", "Nous"],
            "A-Z, case-insensitive",
        );
        let saved = vec!["Nous".to_owned(), "Gone".to_owned(), "Kiro".to_owned()];
        eq(
            sorted(&n, &saved),
            vec!["Nous", "Kiro", "Claude", "Codex", "fx"],
            "saved first, unknown ignored, rest A-Z",
        );
    }

    // main.qml groups / bestPickText (no qml test file for these; basic coverage)
    #[test]
    fn main_groups() {
        let providers = vec![
            json!({ "name": "Kiro", "account": "k@x", "limits": [] }),
            json!({ "name": "fx", "account": "f@x", "limits": [] }),
            json!({ "name": "Claude", "account": "work@x", "limits": [] }),
            json!({ "name": "Claude", "account": "uni@x", "limits": [] }),
        ];
        let gs = groups(&providers, &[]);
        eq(
            gs.iter().map(|g| g.name.clone()).collect::<Vec<_>>(),
            vec!["Claude", "fx", "Kiro"],
            "one section per provider, A-Z",
        );
        eq(
            &gs[0].accounts,
            &vec![2, 3],
            "accounts are provider indices in input order",
        );
        let gs = groups(&providers, &["fx".to_owned()]);
        eq(
            gs.iter().map(|g| g.name.clone()).collect::<Vec<_>>(),
            vec!["fx", "Claude", "Kiro"],
            "saved order first",
        );
        eq(
            &gs[1].accounts,
            &vec![2, 3],
            "indices still point into providers",
        );
    }

    #[test]
    fn shown_drops_hidden_providers() {
        let providers = vec![
            json!({ "name": "Claude", "account": "a@x", "limits": [] }),
            json!({ "name": "Kiro", "account": "k@x", "limits": [] }),
            json!({ "name": "Claude", "account": "b@x", "limits": [] }),
        ];
        let out = shown(&providers, &["Kiro".to_owned()]);
        eq(
            out.iter()
                .map(|p| p["account"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>(),
            vec!["a@x", "b@x"],
            "only the hidden provider's rows go; same-name others stay",
        );
        eq(shown(&providers, &[]).len(), 3, "nothing hidden: all rows");
    }

    #[test]
    fn main_best_pick_line() {
        let two: Map = serde_json::from_str(r#"{"Claude|uni@x": "Uni"}"#).unwrap();
        let empty = Map::new();
        let rows = vec![
            json!({ "name": "Claude", "account": "work@x", "limits": [l("Weekly", json!(80), json!(NOW + 500.0))] }),
            json!({ "name": "Claude", "account": "uni@x", "limits": [l("Weekly", json!(16), json!(NOW + 900.0))] }),
        ];
        eq(
            best_pick_line(&rows, &two, &[], NOW),
            Some("Best pick: Uni · 84% left on Weekly · resets in 15m".to_owned()),
            "named best pick with a reset countdown",
        );
        eq(
            best_pick_line(&rows, &empty, &[], NOW),
            Some("Best pick: Claude 2/2 · 84% left on Weekly · resets in 15m".to_owned()),
            "unnamed best pick shows provider k/n",
        );
        let credits = vec![
            json!({ "name": "A", "account": "a@x", "limits": [l("Credits", json!(95), json!(NOW - 10.0))] }),
        ];
        eq(
            best_pick_line(&credits, &empty, &[], NOW),
            Some("Best pick: A · 100% left on Credits".to_owned()),
            "passed reset: 0 used, no countdown",
        );
        let half = vec![
            json!({ "name": "A", "account": "a@x", "limits": [l("Weekly", json!(16.5), json!(NOW + 900.0))] }),
        ];
        eq(
            best_pick_line(&half, &empty, &[], NOW),
            Some("Best pick: A · 84% left on Weekly · resets in 15m".to_owned()),
            "Math.round(83.5) is 84 (rounds .5 up)",
        );
        eq(
            best_pick_line(&[], &empty, &[], NOW),
            None,
            "nothing rankable -> None (the JS \"\" line)",
        );
    }

    // the tray tooltip's ticket note (the panel's per-account 🎟, summed for the tooltip)
    #[test]
    fn tickets_note_prefers_newest_cached_count_in_either_order() {
        let older = json!({"name":"Claude","who":"same","tickets":3,"reused":true,"fetched":100});
        let newer = json!({"name":"Claude","who":"same","tickets":1,"error":"timed out","fetched":200});
        let zero = json!({"name":"Claude","who":"same","tickets":0,"reused":true,"fetched":300});
        let live = json!({"name":"Claude","who":"same","tickets":2,"fetched":50});
        let stale = json!({"name":"Codex","who":"same","tickets":2,"stale":true,"tickets_fetched":200});
        let cached = json!({"name":"Codex","who":"same","tickets":3,"error":"timed out","fetched":100});
        for (a, b, expected) in [(older, newer.clone(), "🎟 1 reset?"), (newer, zero.clone(), ""),
                                  (zero, live, "🎟 2 resets"), (cached, stale, "🎟 2 resets?")] {
            assert_eq!(tickets_note(&[a.clone(), b.clone()]), expected);
            assert_eq!(tickets_note(&[b, a]), expected);
        }
    }

    #[test]
    fn tickets_note_sums_accounts() {
        eq(tickets_note(&[]), "", "no providers -> no note");
        eq(
            tickets_note(&[json!({"name": "Claude", "account": "a@x", "limits": []})]),
            "",
            "no tickets key -> no note",
        );
        eq(
            tickets_note(&[px(
                "Claude",
                json!([]),
                json!({"tickets": 0}),
            )]),
            "",
            "zero tickets -> no note",
        );
        eq(
            tickets_note(&[px("Claude", json!([]), json!({"tickets": 2}))]),
            "🎟 2 resets",
            "plural",
        );
        eq(
            tickets_note(&[px("Claude", json!([]), json!({"tickets": 1}))]),
            "🎟 1 reset",
            "singular",
        );
        // several accounts sum; a negative or non-integer count counts as nothing
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": 2})),
                px("Codex", json!([]), json!({"tickets": 3})),
            ]),
            "🎟 5 resets",
            "summed over accounts",
        );
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": -4})),
                px("Codex", json!([]), json!({"tickets": 1.5})),
            ]),
            "",
            "negative clamped to 0; a non-integer count reads as 0, like the panel's as_i64",
        );
        let old = |tickets: i64| px("Claude", json!([]), json!({"tickets": tickets, "error": "HTTP Error 429"}));
        let live = || px("Codex", json!([]), json!({"tickets": 1}));
        eq(tickets_note(&[live(), old(1)]), "🎟 2 resets?", "one old count makes the sum unsure");
        eq(tickets_note(&[live(), old(0)]), "🎟 1 reset", "an old row without tickets doesn't");
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": 2, "who": "same"})),
                px("Claude", json!([]), json!({"tickets": 2, "who": "same"})),
            ]),
            "🎟 2 resets",
            "the same account in two folders counts once",
        );
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": 1, "who": "org-a"})),
                px("Claude", json!([]), json!({"tickets": 2, "who": "org-b"})),
            ]),
            "🎟 3 resets",
            "two organisations sharing an email stay separate",
        );
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": 2, "who": "same", "error": "updates after next claude use"})),
                px("Claude", json!([]), json!({"tickets": 1, "who": "same"})),
            ]),
            "🎟 1 reset",
            "a live ticket count beats a cached duplicate",
        );
        eq(
            tickets_note(&[
                px("Claude", json!([]), json!({"tickets": 2, "who": "same", "reused": true})),
                px("Claude", json!([]), json!({"tickets": 0, "who": "same"})),
            ]),
            "",
            "a newly fetched ticket count beats a reused duplicate",
        );
    }

    #[test]
    fn tooltip_line_appends_the_note() {
        let empty = Map::new();
        let rows = vec![json!({
            "name": "Claude", "account": "a@x", "tickets": 2,
            "limits": [l("Weekly", json!(80), json!(NOW + 500.0))]
        })];
        eq(
            tooltip_line(&rows, &empty, &[], false, NOW),
            Some("Best pick: Claude · 20% left on Weekly · resets in 8m · 🎟 2 resets".to_owned()),
            "best-pick line with the ticket note appended",
        );
        let no_pick = vec![px(
            "Claude",
            json!([]),
            json!({"tickets": 1, "error": "rate limited"}),
        )];
        eq(
            tooltip_line(&no_pick, &empty, &[], false, NOW),
            Some("Leftovers: 🎟 1 reset?".to_owned()),
            "no rankable row but tickets: the note alone",
        );
        eq(
            tooltip_line(&rows, &empty, &[], true, NOW),
            Some("Leftovers: last refresh failed".to_owned()),
            "failed refresh: no best pick and no note",
        );
        let plain = vec![json!({"name": "Claude", "account": "a@x", "limits": [l("Weekly", json!(80), json!(NOW + 500.0))]})];
        eq(
            tooltip_line(&plain, &empty, &[], false, NOW),
            best_pick_line(&plain, &empty, &[], NOW),
            "no tickets: the plain best-pick line",
        );
        eq(tooltip_line(&[], &empty, &[], false, NOW), None, "nothing at all -> None");
    }
}
