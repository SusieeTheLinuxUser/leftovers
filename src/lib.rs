//! Prints AI coding plan usage limits as JSON, using the logins their CLIs already saved.
//! Ported from the old limits.py (same JSON on stdout, same ~/.cache/leftovers.json).
//!
//! Every account is a config dir: ~/.claude, ~/.claude_work (CLAUDE_CONFIG_DIR), ~/.codex, ~/.codex-2 (CODEX_HOME)...
//! Tokens are never refreshed here: that could race the CLI's own token rotation and log you out.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs, io};

/// Python's FileNotFoundError / KeyError / any other exception.
#[derive(Debug, PartialEq)]
enum Err {
    NotFound,
    Missing(String),
    /// Only a fixed field name, never a value from the saved login.
    LoginField(&'static str),
    Other(String),
    /// Claude's 429: nobody should ask again before this time (epoch seconds).
    Limited(f64),
    /// Claude wasn't asked: its pause after a 429 lasts until then.
    Paused(f64),
    /// Claude wasn't asked: the cached read is recent enough to show again.
    Recent,
}

impl From<io::Error> for Err {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound {
            Err::NotFound
        } else {
            Err::Other(e.to_string())
        }
    }
}
impl From<serde_json::Error> for Err {
    fn from(e: serde_json::Error) -> Self {
        Err::Other(e.to_string())
    }
}
impl From<rusqlite::Error> for Err {
    fn from(e: rusqlite::Error) -> Self {
        // A CLI database from before its login table existed (older opencode) holds no login.
        if e.to_string().contains("no such table") {
            return Err::NotFound;
        }
        Err::Other(e.to_string())
    }
}

fn other<T>(msg: impl Into<String>) -> Result<T, Err> {
    Err(Err::Other(msg.into()))
}

/// What a provider returns: account, limits, and the free-reset count (None = unknown, keep the cached one).
type Fetch = Result<(String, Vec<Value>, Option<i64>), Err>;

// ---------- small helpers ----------

/// The user's home. On Windows that is the user profile (`USERPROFILE`, as `env::home_dir`
/// reads it since Rust 1.85), never `HOME`: Claude Code and opencode (Node/Bun `os.homedir()`)
/// and Codex keep their logins there, and MSYS2/Cygwin/some installers set a different `HOME`.
pub fn home() -> &'static str {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(|| {
        env::var("HOME").ok().filter(|h| !h.is_empty() && cfg!(not(windows))).unwrap_or_else(|| {
            #[allow(deprecated)]
            env::home_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
        })
    })
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// `data[k]`: a missing key is Python's KeyError.
fn key<'a>(v: &'a Value, k: &str) -> Result<&'a Value, Err> {
    v.get(k).ok_or_else(|| Err::Missing(k.to_string()))
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn num(v: &Value) -> Result<f64, Err> {
    v.as_f64().map_or_else(|| other(format!("expected a number, got {v}")), Ok)
}

fn text(v: &Value) -> Result<&str, Err> {
    v.as_str().map_or_else(|| other(format!("expected a string, got {v}")), Ok)
}

/// A string field or "" (Python's `.get("x", "")`).
fn str_of(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or_default().to_string()
}

fn to_i64(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).unwrap_or(0)
}

fn read_json(path: &str) -> Result<Value, Err> {
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// Python's round(x, 1): round the exact decimal value, ties to even.
fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().unwrap_or(x)
}

/// Python's format(x, "g").
fn fmt_g(x: f64) -> String {
    let sci = format!("{x:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let strip = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if !(-4..6).contains(&exp) {
        format!("{}e{}{:02}", strip(mantissa), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip(&format!("{:.*}", (5 - exp) as usize, x))
    }
}

/// Python's os.path.normpath (lexical only). On Windows `\` counts as `/` too, so
/// `C:\Users\u\.claude` and `C:\Users\u/.claude` dedupe to one account.
fn normpath(p: &str) -> String {
    #[cfg(windows)]
    let p = &p.replace('\\', "/");
    // a drive (`C:`) is a fixed root: `..` must not pop it
    #[cfg(windows)]
    if p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':' {
        return format!("{}{}", &p[..2], normpath(&p[2..]));
    }
    if p.is_empty() {
        return ".".into();
    }
    let init = if p.starts_with("//") && !p.starts_with("///") {
        2
    } else {
        usize::from(p.starts_with('/'))
    };
    let mut out: Vec<&str> = vec![];
    for c in p.split('/') {
        if c.is_empty() || c == "." {
            continue;
        }
        if c != ".." || (init == 0 && out.is_empty()) || out.last() == Some(&"..") {
            out.push(c);
        } else {
            out.pop();
        }
    }
    let path = format!("{}{}", "/".repeat(init), out.join("/"));
    if path.is_empty() {
        ".".into()
    } else {
        path
    }
}

fn expanduser(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => format!("{}/{rest}", home()),
        None if p == "~" => home().to_string(),
        None => p.to_string(),
    }
}

// ---------- time ----------

/// ISO string -> epoch seconds. Empty/null -> None.
fn ts(v: Option<&Value>) -> Result<Option<f64>, Err> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => ts_str(s).map(Some),
        Some(other_v) => other(format!("'{other_v}' is not an ISO string")),
    }
}

fn ts_str(s: &str) -> Result<f64, Err> {
    let dt = DateTime::parse_from_rfc3339(s)
        .map(|d| d.naive_utc())
        // ponytail: Python reads an offset-less time as local time, this reads it as UTC; the APIs always send an offset.
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
        .map_err(|_| Err::Other(format!("Invalid isoformat string: '{s}'")))?;
    // Same maths as Python's datetime.timestamp(): whole microseconds / 1e6.
    let micros = dt.and_utc().timestamp() * 1_000_000 + i64::from(dt.and_utc().timestamp_subsec_micros());
    Ok(micros as f64 / 1e6)
}

/// A reset time in any shape: epoch seconds, epoch milliseconds (> 1e11), or an ISO string.
fn reset_secs(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().map(|f| if f > 1e11 { f / 1000.0 } else { f }),
        // a numeric string is a timestamp too (the Cursor dashboard has been seen sending
        // epoch milliseconds quoted, e.g. \"1797101973000\"); only a non-numeric string is ISO
        Some(Value::String(s)) => match s.parse::<f64>() {
            Ok(f) if f > 1e11 => Some(f / 1000.0),
            Ok(f) if f > 1e9 => Some(f), // epoch seconds
            _ => ts_str(s).ok(),
        },
        _ => None,
    }
}

/// OpenRouter resets key limits at midnight UTC (Mondays for weekly, the 1st for monthly).
fn next_reset(period: Option<&str>, now: f64) -> Option<f64> {
    let period = period?;
    let today = DateTime::from_timestamp(now.floor() as i64, 0)?.date_naive();
    let date = match period {
        "day" => today.succ_opt()?,
        // checked like the day and month branches: at NaiveDate::MAX the next Monday doesn't exist
        "week" => today.checked_add_days(chrono::Days::new(u64::from(7 - today.weekday().num_days_from_monday())))?,
        _ => {
            let (y, m) = if today.month() == 12 { (today.year() + 1, 1) } else { (today.year(), today.month() + 1) };
            NaiveDate::from_ymd_opt(y, m, 1)?
        }
    };
    Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp() as f64)
}

/// The length of a "this month" money window: from the 1st 00:00 UTC of the month containing `now`
/// to `resets` (the 1st of the next month), in seconds. None at the NaiveDate bounds.
fn month_window(resets: f64, now: f64) -> Option<i64> {
    let today = DateTime::from_timestamp(now.floor() as i64, 0)?.date_naive();
    let first = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)?.and_hms_opt(0, 0, 0)?.and_utc().timestamp();
    Some((resets - first as f64) as i64)
}

fn login_text<'a>(login: &'a Value, field: &'static str) -> Result<&'a str, Err> {
    login[field].as_str().filter(|s| !s.trim().is_empty()).ok_or(Err::LoginField(field))
}

fn login_expiry(login: &Value) -> Result<f64, Err> {
    ts_str(login_text(login, "expires_at")?).map_err(|_| Err::LoginField("expires_at"))
}

fn fresh(expires: f64, cli: &str) -> Result<(), Err> {
    if expires < now() {
        return other(format!("updates after next {cli} use"));
    }
    Ok(())
}

// ---------- HTTP ----------

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            // the platform's roots (the Windows cert store), not bundled WebPki: antivirus HTTPS
            // scanning installs its own root there, and WebPki would reject every provider call
            .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
            .build()
            .into()
    })
}

/// GET (or POST with a body) and return the response text.
fn request(url: &str, headers: &[(&str, &str)], body: Option<&str>) -> Result<String, ureq::Error> {
    let a = agent();
    let mut res = match body {
        None => {
            let mut r = a.get(url);
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            r.call()?
        }
        Some(b) => {
            let mut r = a.post(url);
            for (k, v) in headers {
                r = r.header(*k, *v);
            }
            r.send(b)?
        }
    };
    res.body_mut().read_to_string()
}

/// urllib style: `HTTP Error 429: Too Many Requests`.
fn http_err(e: ureq::Error) -> Err {
    match e {
        ureq::Error::StatusCode(c) => {
            let reason = ureq::http::StatusCode::from_u16(c).ok().and_then(|s| s.canonical_reason()).unwrap_or("");
            Err::Other(format!("HTTP Error {c}: {reason}"))
        }
        ureq::Error::Timeout(_) => Err::Other("timed out".into()),
        // offline, DNS, refused, TLS: the reply never came, so don't blame its contents
        ureq::Error::Io(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed | ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            Err::Other("couldn't connect".into())
        }
        e => Err::Other(e.to_string()),
    }
}

fn get(url: &str, headers: &[(&str, &str)]) -> Result<Value, Err> {
    Ok(serde_json::from_str(&request(url, headers, None).map_err(http_err)?)?)
}

fn post_json(url: &str, headers: &[(&str, &str)], payload: &Value) -> Result<Value, Err> {
    let body = payload.to_string();
    Ok(serde_json::from_str(&request(url, headers, Some(&body)).map_err(http_err)?)?)
}

/// Python's urllib.parse.quote_plus.
fn quote_plus(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'.' | b'-' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn jwt(token: &str) -> Result<Value, Err> {
    let Some(part) = token.split('.').nth(1) else {
        return other("list index out of range");
    };
    let bytes = URL_SAFE_NO_PAD.decode(part.trim_end_matches('=')).map_err(|e| Err::Other(e.to_string()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

// ---------- Claude ----------

/// Pinned fallback for [`claude_version`] when no installed CLI can be found to ask (common on
/// Windows, where neither `~/.local/bin` nor the npm shim dir is on PATH). Source: the `latest`
/// dist-tag of `@anthropic-ai/claude-code` on the npm registry
/// (https://registry.npmjs.org/@anthropic-ai/claude-code/latest), checked 2026-12-10 = 2.1.337.
/// Bump it when Anthropic starts treating old CLI versions in the User-Agent as another surface.
const CLAUDE_CLI_PINNED_VERSION: &str = "2.1.337";

/// The CLI's version for the usage request's User-Agent. Never a made-up "x": other surfaces
/// aren't eligible for the free-reset grants, so a placeholder version loses the 🎟 tickets.
/// The native install's binary is named after its version; an npm one resolves to cli.js or a
/// `.cmd` shim: ask it. When nothing is on PATH, try the usual install spots, then the pinned
/// version — anything version-looking, never "x".
fn claude_version() -> &'static str {
    static V: OnceLock<String> = OnceLock::new();
    V.get_or_init(|| {
        let on_path = env::var_os("PATH").and_then(|paths| env::split_paths(&paths).map(|d| d.join(exe("claude"))).find(|p| is_exec(p)));
        on_path
            .as_deref()
            .and_then(version_at)
            .or_else(|| version_at(Path::new(&format!("{}/.local/bin/{}", home(), exe("claude")))))
            .or_else(claude_npm_shim_version)
            .unwrap_or_else(|| CLAUDE_CLI_PINNED_VERSION.to_string())
    })
    .as_str()
}

/// The version of the CLI at `p`: its file name when the native install names the binary after
/// the version, else `<p> --version`'s first word. Only a version-looking answer (leading digit)
/// counts. The canonical path is only for the name check: on Windows it is the `\\?\` form,
/// which cmd.exe rejects, so `p` itself is what runs. A `.cmd` npm shim runs straight through
/// `Command`, whose batch-file quoting copes with spaces in the user's profile path.
fn version_at(p: &Path) -> Option<String> {
    if !is_exec(p) {
        return None;
    }
    let real = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if let Some(n) = real.file_name() {
        let n = n.to_string_lossy();
        if n.starts_with(|c: char| c.is_ascii_digit()) {
            return Some(n.into_owned());
        }
    }
    let out = cmd_stdout(&p.to_string_lossy(), &["--version"]).ok()?;
    out.split_whitespace().next().map(String::from).filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
}

/// The npm global install's version on Windows (`%APPDATA%`), None elsewhere.
fn claude_npm_shim_version() -> Option<String> {
    npm_shim_version_at(&env::var("APPDATA").ok()?)
}

/// The version of the npm global install under `<appdata>\npm`: read from the package.json next
/// to the `claude.cmd` shim, or by running the shim itself.
fn npm_shim_version_at(appdata: &str) -> Option<String> {
    let pkg = format!("{appdata}/npm/node_modules/@anthropic-ai/claude-code/package.json");
    if let Some(v) = read_json(&pkg).ok().and_then(|j| j.get("version")?.as_str().map(String::from)) {
        if v.starts_with(|c: char| c.is_ascii_digit()) {
            return Some(v);
        }
    }
    version_at(Path::new(&format!("{appdata}/npm/claude.cmd")))
}

/// `name` plus the platform's program suffix (`.exe` on Windows, nothing elsewhere).
fn exe(name: &str) -> String {
    format!("{name}{}", env::consts::EXE_SUFFIX)
}

/// A file the user can run. Windows has no exec bit: any file counts there.
fn is_exec(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// Run `prog args…` and return its stdout and whether it exited zero; a missing program is
/// Err::NotFound, 10 s at most.
fn cmd_stdout_status(prog: &str, args: &[&str]) -> Result<(String, bool), Err> {
    cmd_run(prog, args, Duration::from_secs(10))
}

/// SIGKILL `pid`'s process group. Killing only the direct child leaves a grandchild holding
/// the stdout pipe, and a reader waiting for EOF then sits there until that grandchild exits.
#[cfg(unix)]
fn kill_group(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    if let Ok(pid) = i32::try_from(pid) {
        if pid > 0 {
            // SAFETY: pid is the child we spawned, negated so the signal hits its group, not us.
            unsafe { kill(-pid, SIGKILL); }
        }
    }
}

#[cfg(unix)]
fn stop_child(child: &mut std::process::Child) {
    kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// O_NONBLOCK via fcntl. A blocking read can't notice the 10 s cap while a grandchild holds the pipe.
#[cfg(unix)]
fn set_nonblocking(fd: i32) -> bool {
    // C-variadic: declared non-variadic it is UB on Apple arm64, and O_NONBLOCK is 0x4 there,
    // not Linux's 0o4000, so the flag differs per OS too.
    unsafe extern "C" {
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    #[cfg(target_os = "linux")]
    const O_NONBLOCK: i32 = 0o4000;
    #[cfg(not(target_os = "linux"))]
    const O_NONBLOCK: i32 = 0x4; // macOS/BSD
    unsafe {
        let flags = fcntl(fd, F_GETFL, 0);
        flags >= 0 && fcntl(fd, F_SETFL, flags | O_NONBLOCK, 0) >= 0
    }
}

#[cfg(unix)]
fn cmd_run(prog: &str, args: &[&str], limit: Duration) -> Result<(String, bool), Err> {
    use std::os::unix::io::AsRawFd;
    use std::os::unix::process::CommandExt;
    // Own process group, so the timeout can kill grandchildren that inherited the pipe.
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let Some(mut stdout) = child.stdout.take() else {
        stop_child(&mut child);
        return other(format!("{prog} has no stdout"));
    };
    if !set_nonblocking(stdout.as_raw_fd()) {
        stop_child(&mut child);
        return other(format!("{prog} stdout could not be read"));
    }
    let deadline = Instant::now() + limit;
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let status = loop {
        let eof = match read_ready(&mut stdout, &mut out, &mut buf, deadline) {
            Ok(eof) => eof,
            Err(e) => {
                stop_child(&mut child);
                return Err(e.into());
            }
        };
        match child.try_wait() {
            Ok(Some(status)) => {
                // The child is gone. Drain what it already wrote, but don't wait on a grandchild.
                if !eof {
                    let drained = read_ready_until(&mut stdout, &mut out, &mut buf, Instant::now() + Duration::from_millis(200));
                    kill_group(child.id());
                    // A flood past the cap is still an error, not a short successful reply.
                    // So is output cut off before EOF: it may be only the first part of the reply.
                    if !drained? {
                        return other(format!("{prog} output was cut off"));
                    }
                }
                break status;
            }
            Ok(None) if Instant::now() >= deadline => {
                stop_child(&mut child);
                return other(format!("{prog} timed out"));
            }
            Ok(None) => {
                let pause = deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(20));
                if !pause.is_zero() {
                    std::thread::sleep(pause);
                }
            }
            Err(e) => {
                stop_child(&mut child);
                return Err(e.into());
            }
        }
    };
    let out = String::from_utf8(out).map_err(|e| Err::Other(e.to_string()))?;
    Ok((out, status.success()))
}

/// `%SystemRoot%\System32\taskkill.exe`. A bare `taskkill` would let Windows search the exe's own
/// folder first — same reason the tray resolves explorer.exe and reg.exe by full path.
#[cfg(windows)]
fn taskkill_exe() -> String {
    format!(r"{}\System32\taskkill.exe", env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string()))
}

/// Windows: pipes can't be made non-blocking, so a thread reads and this one keeps the clock.
/// On timeout `taskkill /T` ends the whole tree, so a grandchild holding the pipe dies too.
/// ponytail: a reader stuck on a pipe taskkill couldn't close leaks one thread; a Job Object would fix that.
#[cfg(windows)]
fn cmd_run(prog: &str, args: &[&str], limit: Duration) -> Result<(String, bool), Err> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000; // no console window flashing up from the tray app
    let mut child = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    let stop = |child: &mut std::process::Child| {
        let _ = Command::new(taskkill_exe())
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        let _ = child.kill();
        let _ = child.wait();
    };
    let Some(mut stdout) = child.stdout.take() else {
        stop(&mut child);
        return other(format!("{prog} has no stdout"));
    };
    let deadline = Instant::now() + limit;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut out, mut buf) = (Vec::new(), [0u8; 8192]);
        // a blocking read only returns Ok(false) once the deadline passed mid-stream
        let _ = tx.send(read_ready(&mut stdout, &mut out, &mut buf, deadline).map(|eof| eof.then_some(out)));
    });
    let out = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(Ok(Some(out))) => out,
        Ok(Err(e)) => {
            stop(&mut child);
            return Err(e.into());
        }
        Ok(Ok(None)) | Err(_) => {
            stop(&mut child);
            return other(format!("{prog} timed out"));
        }
    };
    // stdout is closed; the process itself still gets the rest of the cap to exit
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                stop(&mut child);
                return other(format!("{prog} timed out"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            // a wait error must not return with the child (and its tree) still running
            Err(e) => {
                stop(&mut child);
                return Err(e.into());
            }
        }
    };
    let out = String::from_utf8(out).map_err(|e| Err::Other(e.to_string()))?;
    Ok((out, status.success()))
}

/// Most a CLI may print. A flood past this fails at once instead of growing memory and spinning past the cap.
const MAX_OUT: usize = 1 << 20;

/// Read what is already in the pipe, stopping at `deadline` so a steady stream can't hold us past it. `Ok(true)` means EOF.
fn read_ready(stdout: &mut impl Read, out: &mut Vec<u8>, buf: &mut [u8], deadline: Instant) -> io::Result<bool> {
    loop {
        match stdout.read(buf) {
            Ok(0) => return Ok(true),
            Ok(n) if out.len() + n > MAX_OUT => return Err(io::Error::other("output too large")),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if Instant::now() >= deadline {
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e),
        }
    }
}

/// Keep reading until EOF or `deadline`, whichever comes first. A quiet grandchild must not stall us.
#[cfg(unix)]
fn read_ready_until(stdout: &mut impl Read, out: &mut Vec<u8>, buf: &mut [u8], deadline: Instant) -> io::Result<bool> {
    loop {
        match read_ready(stdout, out, buf, deadline)? {
            true => return Ok(true),
            false if Instant::now() >= deadline => return Ok(false),
            false => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// Run `prog args…` and return its stdout; a missing program is Err::NotFound, 10 s at most.
fn cmd_stdout(prog: &str, args: &[&str]) -> Result<String, Err> {
    Ok(cmd_stdout_status(prog, args)?.0)
}

/// Anthropic refused this login: Claude Code then keeps it with blank tokens, until the next /login.
const CLAUDE_SIGNED_OUT: &str = "signed out, run /login in Claude Code to sign in again";

/// This dir's login: (email, identity, token). No request.
fn claude_login(d: &str) -> Result<(String, String, String), Err> {
    let file = read_json(&format!("{d}/.credentials.json"))?;
    // Claude Code keeps MCP logins in this file too, so it outlives a signed-out account.
    let Some(creds) = file.get("claudeAiOauth").filter(|c| truthy(c)) else { return Err(Err::NotFound) };
    // The default dir keeps its account info next to it, CLAUDE_CONFIG_DIR ones keep it inside.
    let info = if d == normpath(&format!("{}/.claude", home())) { format!("{}/.claude.json", home()) } else { format!("{d}/.claude.json") };
    let info = read_json(&info).ok().and_then(|j| j.get("oauthAccount").cloned()).unwrap_or_default();
    let email = info.get("emailAddress").and_then(Value::as_str).unwrap_or_default().to_string();
    // Which account and organisation the numbers belong to: after a `/login` into another one, a
    // failed fetch must not show the old account's cached bars.
    let id = [creds, &info].into_iter().find_map(|v| {
        let part = |k: &str| v.get(k)?.as_str().filter(|s| !s.is_empty());
        Some(format!("{}/{}", part("accountUuid")?, part("organizationUuid")?))
    });
    let id = id.unwrap_or_default();
    note_cache_id("Claude", d, id.clone());
    if creds["accessToken"] == "" && !truthy(&creds["refreshToken"]) {
        return other(CLAUDE_SIGNED_OUT);
    }
    let expires = creds.get("expiresAt").and_then(Value::as_f64).ok_or(Err::LoginField("expiresAt"))? / 1000.0;
    fresh(expires, "claude")?;
    Ok((email, id, login_text(creds, "accessToken")?.to_string()))
}

fn claude(d: &str) -> Fetch {
    // cedar_ember=1 adds the free limit resets Anthropic grants, skip_spend=1 matches T3 Code's
    // request (apps/server/src/provider/claudeResetCredits.ts) — same request, same grants.
    claude_at(d, "https://api.anthropic.com/api/oauth/usage?cedar_ember=1&skip_spend=1")
}

/// claude() with the address as a parameter, so tests can answer from a local server.
fn claude_at(d: &str, url: &str) -> Fetch {
    let (email, _, token) = claude_login(d)?;
    // Generic clients get 429 here, and other surfaces aren't eligible for resets: identify as the CLI.
    let mut res = agent()
        .get(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .header("User-Agent", format!("claude-cli/{} (external, cli)", claude_version()))
        .config()
        .http_status_as_error(false) // ureq's status error would drop the 429's Retry-After
        .build()
        .call()
        .map_err(http_err)?;
    let status = res.status().as_u16();
    if status == 429 {
        // Retry-After is usually 0 here, which only earns another 429: it can make the pause longer, never shorter.
        let secs = res.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse::<u32>().ok()).unwrap_or(0);
        return Err(Err::Limited((now() + f64::from(secs).clamp(CLAUDE_PAUSE, MAX_PAUSE)).floor()));
    }
    if status >= 400 {
        return Err(http_err(ureq::Error::StatusCode(status)));
    }
    let data = serde_json::from_str(&res.body_mut().read_to_string().map_err(http_err)?)?;
    let (limits, tickets) = claude_parse(&data, now())?;
    Ok((email, limits, Some(tickets)))
}

/// Claude's usage page gives each account one answer every 2 minutes and saves up a few (measured
/// 2026-12-22), and whoever asks first gets it: this widget, T3 Code, Claude Code, an agent running
/// the helper by hand. So a read younger than this is shown again instead of asking. Under the
/// widget's 5 minutes, so its own refresh does ask.
const CLAUDE_RECENT: f64 = 4.0 * 60.0;

/// After a 429 nobody asks for that account this long. By then there is an answer again, unless
/// another app took it. Shorter than CLAUDE_RECENT, or trying again would ask for the accounts that
/// did answer too; and no multiple of T3 Code's 5 minutes, or the widget would come right after it
/// (and get the 429) every time.
const CLAUDE_PAUSE: f64 = 3.0 * 60.0;

/// The longest pause, whatever Retry-After says (and whatever a wrong clock once stored).
const MAX_PAUSE: f64 = 3600.0;

/// May Claude be asked for this dir's account now? Not while its cached read is recent (`live` asks
/// anyway), nor during the pause after a 429 (`live` waits too).
// ponytail: a helper that starts while another is still asking asks too; share the answer through the cache as
// soon as it is in, not at the end of the run, if that ever matters
fn claude_may_ask(d: &str, cache: &Map<String, Value>, live: bool) -> Result<(), Err> {
    let (email, id, _) = claude_login(d)?;
    let at = now();
    // Only skip a request if row() can reuse the read. A v0.14 email alone cannot
    // distinguish two organisations when the login now supplies an identity.
    let read = cache.get(&format!("Claude:{d}"))
        .filter(|c| if id.is_empty() {
            same_account(c, Some(&json!(email)), None, true)
        } else {
            c.get("id").and_then(Value::as_str) == Some(id.as_str())
        })
        .and_then(|c| c.get("fetched")?.as_f64());
    // an age below 0 (the clock was set back) is no age at all: ask
    if !live && read.is_some_and(|f| (0.0..CLAUDE_RECENT).contains(&(at - f))) {
        return Err(Err::Recent);
    }
    let until = cache.get(&format!("pause:Claude:{id}")).and_then(|p| p["until"].as_f64());
    until.filter(|u| (at..at + MAX_PAUSE).contains(u)).map_or(Ok(()), |u| Err(Err::Paused(u)))
}

fn claude_parse(data: &Value, now: f64) -> Result<(Vec<Value>, i64), Err> {
    let grants = data.get("cedar_ember").filter(|v| truthy(v));
    let eligible = grants.and_then(|g| g.get("eligible")).is_some_and(truthy);
    let mut tickets = 0i64;
    for g in grants.and_then(|g| g.get("grants")).and_then(Value::as_array).into_iter().flatten() {
        // An ends_at that parses but is not in the future (epoch 0 included) has expired; an
        // absent or unparseable one counts as no end date. A resets_left below 0 is clamped:
        // it must not subtract from the count (T3 Code's schema requires Int >= 0).
        if eligible
            && g.get("usable_now").is_some_and(truthy)
            && !g.get("paused").is_some_and(truthy)
            && ts(g.get("ends_at")).ok().flatten().is_none_or(|t| t > now)
        {
            // saturate: a resets_left at the i64 bounds must not overflow the count
            tickets = tickets.saturating_add(g.get("resets_left").map_or(0, |v| to_i64(v).max(0)));
        }
    }
    let mut limits = vec![];
    for (k, name) in [
        ("five_hour", "Session"),
        ("seven_day", "Weekly"),
        ("seven_day_opus", "Weekly Opus"),
        ("seven_day_sonnet", "Weekly Sonnet"),
    ] {
        if let Some(v) = data.get(k).filter(|v| truthy(v)) {
            // the pace marker needs the window length: Session is 5h, the weekly ones 7d
            let window = if k == "five_hour" { 5 * 3600 } else { 7 * 86400 };
            let mut l = json!({"name": name, "used": key(v, "utilization")?, "resets": ts(v.get("resets_at"))?});
            l["window"] = json!(window);
            // one model's week, like the `limits` list's model buckets below: used up, it leaves the others usable
            if matches!(k, "seven_day_opus" | "seven_day_sonnet") {
                l["extra"] = json!(true);
            }
            limits.push(l);
        }
    }
    // `limits` lists every window with its display name, including ones the fixed keys above don't have
    // (e.g. a model's own weekly bucket during a launch promo: kind "weekly_scoped", scope.model "Fable").
    // Show each new one, named by the API; `extra` keeps them out of the panel's pick. Odd entries are skipped.
    for l in data.get("limits").and_then(Value::as_array).into_iter().flatten() {
        let kind = str_of(l.get("kind"));
        let Some(used) = l.get("percent").filter(|p| p.is_number()) else { continue };
        if kind == "session" || kind == "weekly_all" {
            continue;
        }
        let scope: Vec<&str> = ["model", "surface"]
            .iter()
            .filter_map(|s| l.get("scope")?.get(s)?.get("display_name")?.as_str())
            .collect();
        let words = if scope.is_empty() { kind.replace('_', " ") } else { format!("{} {}", str_of(l.get("group")), scope.join(" ")) };
        let mut name = words.trim().to_string();
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        if !name.is_empty() && !limits.iter().any(|x| x["name"] == name) {
            let resets = ts(l.get("resets_at")).ok().flatten();
            limits.push(json!({"name": name, "used": used, "resets": resets, "extra": true}));
        }
    }
    Ok((limits, tickets))
}

// ---------- Codex ----------

fn window_name(minutes: i64) -> String {
    match minutes {
        300 => "Session".into(),
        10080 => "Weekly".into(),
        43200 => "Monthly".into(),
        m => format!("{}h", m.div_euclid(60)),
    }
}

fn codex(d: &str) -> Fetch {
    let auth = read_json(&format!("{d}/auth.json"))?;
    // API key login: no ChatGPT plan to show
    let Some(tokens) = auth.get("tokens").filter(|t| truthy(t)) else {
        return Err(Err::NotFound);
    };
    // The email is only the row's label: an odd or missing id_token must not lose the account
    // (and with it the live fetch and the session-log fallback), so default it to "". The cache
    // identity is the tokens' account_id instead, captured from this snapshot (not re-read
    // later), so a blank label can't lose this account's cached limits.
    note_cache_id("Codex", d, str_of(tokens.get("account_id")));
    let email = key(tokens, "id_token").and_then(text).and_then(jwt).map_or_else(|_| String::new(), |j| str_of(j.get("email")));
    match codex_live(tokens) {
        Ok((limits, tickets)) => Ok((email, limits, Some(tickets))),
        // Expired login or API hiccup: the newest local session log still has the numbers from your last run.
        Err(e) => {
            // A shared sessions folder (T3 Code extra accounts) can hold another account's newest
            // line. Those numbers are untrusted, so keep the live error: row() still shows this
            // account's own cached bars when the cache id matches.
            if shares_sessions(d, &codex_dirs()) {
                return Err(e);
            }
            match codex_logs(d)? {
                Some(mut limits) => {
                    // The stale row drops the live error, so keep a mark when that error was
                    // "no network". A 429, 401 or expired login must not look offline.
                    if let Some(first) = limits.first_mut().and_then(Value::as_object_mut) {
                        // row() drops these log numbers when the cache belongs to another login
                        // in the same folder, and then needs the live error text.
                        first.insert("live_error".into(), json!(why("Codex", &e)));
                        if matches!(&e, Err::Other(m) if m == "couldn't connect" || m == "timed out") {
                            first.insert("offline".into(), json!(true));
                        }
                    }
                    Ok((email, limits, None))
                }
                None => Err(e),
            }
        }
    }
}

fn codex_live(tokens: &Value) -> Result<(Vec<Value>, i64), Err> {
    let access = login_text(tokens, "access_token")?;
    let exp = jwt(access).ok().and_then(|j| j.get("exp").and_then(Value::as_f64)).ok_or(Err::LoginField("exp"))?;
    fresh(exp, "codex")?;
    let data = get(
        "https://chatgpt.com/backend-api/wham/usage",
        &[
            ("Authorization", &format!("Bearer {access}")),
            ("ChatGPT-Account-Id", login_text(tokens, "account_id")?),
            ("User-Agent", "codex-cli"),
        ],
    )?;
    codex_wham(&data)
}

fn codex_wham(data: &Value) -> Result<(Vec<Value>, i64), Err> {
    let rl = key(data, "rate_limit")?;
    let mut limits = vec![];
    for w in [rl.get("primary_window"), rl.get("secondary_window")].into_iter().flatten().filter(|w| truthy(w)) {
        let secs = num(key(w, "limit_window_seconds")?)?;
        let minutes = (secs / 60.0).floor() as i64;
        let mut l = json!({
            "name": window_name(minutes),
            "used": key(w, "used_percent")?,
            "resets": json!(reset_secs(w.get("reset_at"))),
        });
        l["window"] = json!(secs as i64); // the window length itself, for the pace marker
        limits.push(l);
    }
    // Free limit resets ChatGPT hands out, spendable from the Codex app.
    let tickets = data
        .get("rate_limit_reset_credits")
        .filter(|c| truthy(c))
        .and_then(|c| c.get("available_count"))
        .map_or(0, to_i64);
    Ok((limits, tickets))
}

/// Non-hidden sub directories of `dir`, sorted by name.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && e.path().is_dir())
        .map(|e| e.path())
        .collect();
    v.sort();
    v
}

/// Whether another Codex dir uses the same sessions folder: T3 Code links its extra accounts' one to
/// the main home's, and a log line doesn't say which account wrote it.
fn shares_sessions(d: &str, dirs: &[String]) -> bool {
    let real = |p: &str| fs::canonicalize(Path::new(p).join("sessions")).ok();
    let Some(mine) = real(d) else { return false };
    let mine_dir = fs::canonicalize(d).ok();
    dirs.iter().any(|o| {
        if o.is_empty() || normpath(o) == normpath(d) {
            return false;
        }
        // CODEX_HOME and ~/.codex can be two names for the same folder. That is one account,
        // not two accounts sharing a sessions folder.
        if mine_dir.is_some() && fs::canonicalize(o).ok() == mine_dir {
            return false;
        }
        real(o).as_ref() == Some(&mine)
    })
}

/// Remove the internal live-error text from session-log limits and return it.
fn take_live_error(limits: &mut [Value]) -> Option<String> {
    let mut text = None;
    for l in limits.iter_mut().filter_map(Value::as_object_mut) {
        text = l.remove("live_error").and_then(|s| s.as_str().map(str::to_string)).or(text);
    }
    text
}

/// Remove the internal `seen` (when Codex logged these numbers) from session-log limits and return it.
fn take_seen(limits: &mut [Value]) -> Option<f64> {
    let mut seen = None;
    for l in limits.iter_mut().filter_map(Value::as_object_mut) {
        seen = l.remove("seen").and_then(|s| s.as_f64()).or(seen); // every limit of a line carries the same time
    }
    seen
}

/// The newest session log with rate limits in it (sessions/Y/M/D/rollout-*.jsonl), newest line first.
fn codex_logs(d: &str) -> Result<Option<Vec<Value>>, Err> {
    let mut files: Vec<(SystemTime, PathBuf)> = vec![];
    for day in subdirs(&Path::new(d).join("sessions")).iter().flat_map(|y| subdirs(y)).flat_map(|m| subdirs(&m)) {
        for e in fs::read_dir(day).into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("rollout-") && name.ends_with(".jsonl") {
                if let Ok(m) = e.metadata() {
                    if m.is_file() {
                        files.push((m.modified().unwrap_or(UNIX_EPOCH), e.path()));
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, path) in files {
        let Ok(bytes) = fs::read(&path) else { continue };
        for line in String::from_utf8_lossy(&bytes).lines().rev() {
            // A malformed line (e.g. missing used_percent) must not abort the
            // scan; skip it and keep looking at older lines/files.
            if let Ok(Some(out)) = codex_log_line(line) {
                return Ok(Some(out));
            }
        }
    }
    Ok(None)
}

fn codex_log_line(line: &str) -> Result<Option<Vec<Value>>, Err> {
    if !line.contains("\"rate_limits\"") {
        return Ok(None);
    }
    // codex may still be writing the last line
    let Ok(v) = serde_json::from_str::<Value>(line) else { return Ok(None) };
    let Some(rl) = v.get("payload").and_then(|p| p.get("rate_limits")).and_then(Value::as_object) else {
        return Ok(None);
    };
    let seen = v.get("timestamp").and_then(Value::as_str).and_then(|s| ts_str(s).ok());
    let mut out = vec![];
    for w in rl.values() {
        let Some(obj) = w.as_object() else { continue };
        let Some(minutes) = obj.get("window_minutes").filter(|m| truthy(m)) else { continue };
        // A null (or other non-number) used_percent must not become a bar (the widget would show
        // 100% left), nor drop that window's bar: skip the whole line so the scan reaches an older one.
        let Some(used) = obj.get("used_percent").filter(|u| u.is_number()) else { return Ok(None) };
        // window_minutes x 60 can overflow on a corrupt entry: skip the whole line (like a
        // malformed one) instead of wrapping into a bogus window, so the scan reaches an older one.
        let Some(window) = to_i64(minutes).checked_mul(60) else { return Ok(None) };
        let mut l = json!({
            "name": window_name(to_i64(minutes)),
            "used": used,
            // normalize like the live wham path: epoch ms, a quoted timestamp or an ISO string
            // all become epoch seconds, so the countdown and refill_passed work on the fallback row
            "resets": json!(reset_secs(obj.get("resets_at"))),
        });
        l["window"] = json!(window); // window_minutes is the window length in minutes
        if let Some(seen) = seen {
            l["seen"] = json!(seen); // for stale_limits; never printed or cached
        }
        out.push(l);
    }
    Ok(Some(out).filter(|o| !o.is_empty()))
}

// ---------- Grok ----------

/// What an empty Grok row says: its reply had no percentage (see grok_limits).
const GROK_NO_PERCENT: &str = "nothing used yet this week, or no active plan";
/// No grok login, and the Cursor one is a plan of its own: only said when there are old Grok numbers to explain.
const CURSOR_MONTHLY: &str = "Cursor's plan is monthly, not Grok Build's week";

fn grok(d: &str) -> Fetch {
    match grok_proxy(d) {
        Ok(f) => Ok(f),
        // the grok CLI's login is stale (or gone): the Cursor dashboard serves the same
        // current-period usage to cursor-agent's login — a read-only status call, no Grok spend
        Err(e) => match cursor_usage() {
            Ok(f) if is_grok_week(&f.1) => Ok(f),
            // a month-long cycle is Cursor's own plan (0% for a Grok-only X Premium user), not
            // Grok Build's weekly allowance: keep the grok error so the card shows the last real numbers.
            // A missing grok login (NotFound) would drop the row before the cache is read, so say why instead.
            Ok(_) if matches!(e, Err::NotFound) => other(CURSOR_MONTHLY),
            Ok(_) => Err(e),
            Err(_) => Err(e), // no cursor login either: report the original grok error (cache shows)
        },
    }
}

fn grok_proxy(d: &str) -> Fetch {
    // One entry per login; the most recently refreshed one is the account grok is using.
    let file = read_json(&format!("{d}/auth.json"))?;
    let Some(auth) = grok_active(&file)? else { return Err(Err::NotFound) }; // signed out
    let expires = when(&auth["expires_at"]).ok_or(Err::LoginField("expires_at"))?;
    fresh(expires, "grok")?;
    let bearer = format!("Bearer {}", login_text(auth, "key")?);
    let data = get("https://cli-chat-proxy.grok.com/v1/billing?format=credits", &[("Authorization", &bearer)])?;
    Ok((str_of(auth.get("email")), grok_limits(key(&data, "config")?)?, None))
}

/// Whether a Cursor dashboard reading is Grok Build's week: every bar has a 6–8 day cycle window.
/// A month-long cycle (Cursor's own plan) or a reply without cycle bounds (no window) is not.
fn is_grok_week(limits: &[Value]) -> bool {
    !limits.is_empty() && limits.iter().all(|l| l["window"].as_i64().is_some_and(|w| (6 * 86400..=8 * 86400).contains(&w)))
}

/// cursor-agent's saved login file (`~/.config/cursor/auth.json` on Linux/macOS,
/// `%APPDATA%\Cursor\auth.json` on Windows). Read-only: the token is never refreshed here.
fn cursor_auth_file() -> String {
    if cfg!(windows) {
        format!("{}/Cursor/auth.json", env::var("APPDATA").unwrap_or_else(|_| home().to_string()))
    } else {
        format!("{}/.config/cursor/auth.json", home())
    }
}

/// The access token the Cursor dashboard API takes: `CURSOR_AUTH_TOKEN`, else cursor-agent's
/// saved login, else a `CURSOR_API_KEY` traded for one (like @cursor/sdk does). NotFound when none.
fn cursor_token() -> Result<String, Err> {
    if let Some(t) = env::var("CURSOR_AUTH_TOKEN").ok().filter(|t| !t.is_empty()) {
        return Ok(t);
    }
    if let Ok(auth) = read_json(&cursor_auth_file()) {
        if let Ok(t) = key(&auth, "accessToken").and_then(text) {
            if !t.is_empty() {
                return Ok(t.to_string());
            }
        }
    }
    if let Some(k) = env::var("CURSOR_API_KEY").ok().filter(|k| !k.is_empty()) {
        let bearer = format!("Bearer {k}");
        let data = post_json(
            "https://api2.cursor.sh/auth/exchange_user_api_key",
            &[("Authorization", bearer.as_str()), ("Content-Type", "application/json")],
            &json!({}),
        )?;
        return Ok(text(key(&data, "accessToken")?)?.to_string());
    }
    Err(Err::NotFound)
}

/// The Cursor dashboard's current-period usage — the same read-only call T3 Code's cursor
/// provider makes (`POST /aiserver.v1.DashboardService/GetCurrentPeriodUsage`, the CLI's own
/// headers). Grok Build's weekly allowance is the plan's usage for the billing cycle.
fn cursor_usage() -> Fetch {
    let token = cursor_token()?;
    let bearer = format!("Bearer {token}");
    let data = post_json(
        "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        &[
            ("Authorization", bearer.as_str()),
            // Connect unary requires this content type on a JSON body (a missing one is a 415)
            ("Content-Type", "application/json"),
            ("connect-protocol-version", "1"),
            ("x-cursor-client-type", "cli"),
        ],
        &json!({}),
    )?;
    Ok((String::new(), cursor_limits(&data)?, None))
}

/// `GetCurrentPeriodUsage`'s reply -> one bar for the billing cycle (Grok Build's weekly
/// allowance): `resets` = billingCycleEnd and `window` = the cycle's length, so the bar shows
/// the countdown and gets a pace marker. The used percent is the plan's total (auto/Grok models
/// included); the API-only percent is pay-as-you-go and is not this bar.
fn cursor_limits(data: &Value) -> Result<Vec<Value>, Err> {
    let plan = key(data, "planUsage")?;
    let used = plan
        .get("totalPercentUsed")
        .and_then(Value::as_f64)
        .or_else(|| plan.get("autoPercentUsed").and_then(Value::as_f64))
        .ok_or_else(|| Err::Missing("planUsage percent".into()))?;
    let start = reset_secs(data.get("billingCycleStart"));
    let end = reset_secs(data.get("billingCycleEnd"));
    let resets = end.filter(|e| *e > 0.0);
    let mut l = json!({"name": "Weekly", "used": used, "resets": resets});
    if let (Some(s), Some(e)) = (start, end) {
        if e > s {
            let w = (e - s) as i64;
            if !(6 * 86400..=8 * 86400).contains(&w) {
                l["name"] = json!("Monthly"); // not a week-long cycle
            }
            l["window"] = json!(w); // the cycle length itself, for the pace marker
        }
    }
    Ok(vec![l])
}

/// The login grok is using: the entry with the latest expiry. Compared as instants, not text —
/// string-compare gets mixed offsets wrong ("…T18:59:33.334+00:00" < "…T18:59:33Z" as strings).
fn grok_active(file: &Value) -> Result<Option<&Value>, Err> {
    let mut best: Option<(&Value, Option<f64>)> = None;
    for a in file.as_object().into_iter().flat_map(Map::values) {
        // a missing or unreadable expiry sorts lowest: it must not win over one that parses —
        // and one malformed saved login must not fail the whole file (the other entries still count)
        let t = a.get("expires_at").and_then(when);
        if best.as_ref().is_none_or(|(_, bt)| t > *bt) {
            best = Some((a, t));
        }
    }
    Ok(best.map(|(a, _)| a))
}

/// An auth.json `expires_at` as epoch seconds: an ISO string parsed properly, a number taken as-is.
/// None when it is neither.
fn when(v: &Value) -> Option<f64> {
    match v {
        Value::String(s) => ts_str(s).ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn grok_limits(data: &Value) -> Result<Vec<Value>, Err> {
    // No creditUsagePercent: nothing used since the reset (Grok leaves a 0 out), or the plan ended.
    // Both replies carry the same running period (the ended one seen live 2026-11-08), so there is
    // no number to show: a 0 here would advertise a dead plan as 100% left. See GROK_NO_PERCENT.
    let Some(used) = data.get("creditUsagePercent") else { return Ok(vec![]) };
    let period = data.get("currentPeriod").filter(|p| truthy(p));
    let weekly = period.and_then(|p| p.get("type")).and_then(Value::as_str).is_some_and(|t| t.contains("WEEKLY"));
    let mut l = json!({
        "name": if weekly { "Weekly" } else { "Credits" },
        "used": used,
        "resets": ts(period.and_then(|p| p.get("end")))?,
    });
    if weekly {
        l["window"] = json!(7 * 86400); // the weekly credit period
    }
    Ok(vec![l])
}

// ---------- Antigravity ----------

fn antigravity(d: &str) -> Fetch {
    // Antigravity's own CLI prints the same quota and needs no fresh token, but it has its own
    // login (the system keyring), so its numbers are used only when it says it is signed in to
    // this account. Anything else goes through the API.
    let oauth = read_json(&format!("{d}/antigravity-oauth-token"));
    if let Ok(oauth) = &oauth {
        let email = str_of(oauth.get("id_token_email"));
        if let Some(limits) = antigravity_cli_usage(&email) {
            return Ok((email, limits, None));
        }
    }
    match antigravity_api(d) {
        // Logged in but no API credentials: a plain error keeps the cached bars instead of hiding them.
        Err(Err::NotFound) if oauth.is_ok() => other("Antigravity CLI didn't answer"),
        r => r,
    }
}

/// Antigravity's CLI: a standalone `agy` on PATH, else the newest one T3 Code ships under
/// ~/.t3/tools/antigravity-acp/<arch>/versions/<hash>/.
fn antigravity_cli() -> Option<PathBuf> {
    let on_path = env::var_os("PATH").and_then(|paths| env::split_paths(&paths).map(|d| d.join(exe("agy"))).find(|p| is_exec(p)));
    if let Some(p) = on_path {
        return Some(p);
    }
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for hash in subdirs(Path::new(&format!("{}/.t3/tools/antigravity-acp", home())))
        .iter()
        .flat_map(|arch| subdirs(&arch.join("versions")))
    {
        let p = hash.join(exe("antigravity"));
        if let Ok(m) = fs::metadata(&p) {
            if m.is_file() {
                let modified = m.modified().unwrap_or(UNIX_EPOCH);
                if best.as_ref().is_none_or(|(b, _)| modified > *b) {
                    best = Some((modified, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Where the CLI's `--log-file` goes: `$XDG_RUNTIME_DIR` (a per-user 0700 dir) when set. Without
/// one (cron, a bare ssh session) the system temp dir would do — but it is world-readable and the
/// log holds the signed-in account's email (and possibly tokens), so fall back to a private 0700
/// dir under the cache instead; only when even that can't be made is the temp dir used.
fn antigravity_log_dir() -> PathBuf {
    if let Some(d) = env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let d = PathBuf::from(home()).join(".cache/leftovers");
    match fs::create_dir_all(&d) {
        Ok(()) => {
            // best effort: tighten to 0700 (the dir may predate this and be 0755); a file inside
            // a 0700 dir is unreadable to other users whatever its own mode is
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
            }
            d
        }
        Err(_) => env::temp_dir(),
    }
}

/// `antigravity usage --json`; None when there is no binary, it times out, exits non-zero, reports
/// a status other than SUCCESS, or isn't signed in to `email` — the caller then falls back to the
/// API. The usage JSON names no account, so the signed-in one is read from the CLI's own log.
fn antigravity_cli_usage(email: &str) -> Option<Vec<Value>> {
    let Some(cli) = antigravity_cli() else {
        eprintln!("leftovers: Antigravity CLI usage skipped: no CLI binary found");
        return None;
    };
    let dir = antigravity_log_dir();
    // Accounts are fetched in parallel threads: one log per call, not just per process.
    static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let log = dir.join(format!("leftovers-antigravity-{}-{n}.log", std::process::id()));
    let log_arg = log.to_string_lossy().into_owned();
    let run = cmd_stdout_status(&cli.to_string_lossy(), &["--log-file", &log_arg, "usage", "--json"]);
    let signed_in = fs::read_to_string(&log).ok().and_then(|l| antigravity_cli_email(&l).map(str::to_owned));
    let _ = fs::remove_file(&log);
    let (out, ok) = match run {
        Ok(r) => r,
        Err(_) => {
            eprintln!("leftovers: Antigravity CLI usage skipped: the CLI run failed or timed out");
            return None;
        }
    };
    if !ok {
        eprintln!("leftovers: Antigravity CLI usage skipped: the CLI exited non-zero");
        return None;
    }
    let Some(signed_in) = signed_in else {
        eprintln!("leftovers: Antigravity CLI usage skipped: no \"authenticated successfully\" line in the CLI log");
        return None;
    };
    if email.is_empty() {
        eprintln!("leftovers: Antigravity CLI usage skipped: empty account email");
        return None;
    }
    if !signed_in.eq_ignore_ascii_case(email) {
        eprintln!("leftovers: Antigravity CLI usage skipped: the CLI is signed in to a different account");
        return None;
    }
    match antigravity_cli_limits(&out) {
        Ok(limits) => Some(limits),
        Err(e) => {
            eprintln!("leftovers: Antigravity CLI usage skipped: {}", diag(&e));
            None
        }
    }
}

/// The account in the CLI log's last "OAuth: authenticated successfully as <email>" line.
fn antigravity_cli_email(log: &str) -> Option<&str> {
    const MARK: &str = "authenticated successfully as ";
    log.rfind(MARK).and_then(|i| log[i + MARK.len()..].split_whitespace().next())
}

/// "Gemini Models" -> "Gemini", "Claude & GPT Models" -> "Claude & GPT".
fn antigravity_group_name(group: &str) -> String {
    group.strip_suffix(" Models").unwrap_or(group).to_string()
}

/// `antigravity usage --json`: one bar per enabled bucket, named after its group like the API path.
fn antigravity_cli_limits(out: &str) -> Result<Vec<Value>, Err> {
    let v: Value = serde_json::from_str(out)?;
    if key(&v, "status")?.as_str() != Some("SUCCESS") {
        return other("antigravity usage status is not SUCCESS");
    }
    let data = key(key(&v, "command")?, "data")?;
    let mut limits = vec![];
    // A SUCCESS without groups is a changed format, not "no plan": error so the API is tried.
    let groups = key(data, "groups")?.as_array().ok_or_else(|| Err::Missing("groups".into()))?;
    for group in groups {
        let base = antigravity_group_name(&str_of(group.get("name")));
        // Missing or non-array buckets is a changed format: error so the API is tried, cache kept.
        for b in key(group, "buckets")?.as_array().ok_or_else(|| Err::Missing("buckets".into()))? {
            if b.get("disabled").is_some_and(truthy) {
                continue;
            }
            let window = b.get("window").and_then(Value::as_str).unwrap_or("weekly");
            let name = match window {
                "weekly" => base.clone(),
                w => format!("{base} {w}"),
            };
            // A bucket without remaining_fraction is a changed format: error so the API is tried.
            let (_, shown) = antigravity_used(b.get("remaining_fraction"))?
                .ok_or_else(|| Err::Missing("remaining_fraction".into()))?;
            let mut l = json!({"name": name, "used": shown, "resets": ts(b.get("reset_time"))?});
            if window == "weekly" {
                l["window"] = json!(7 * 86400); // the weekly quota window
            }
            limits.push(l);
        }
    }
    // SUCCESS with no enabled bucket names no quota at all: an Ok with [] would say "no active
    // plan" and wipe the cached bars, so error and let the API try (it refuses the same case).
    if limits.is_empty() {
        return Err(Err::Missing("enabled buckets".into()));
    }
    Ok(limits)
}

/// The unofficial Google API path, kept as a fallback when the CLI can't be used.
fn antigravity_api(d: &str) -> Fetch {
    // Google never rotates refresh tokens, so minting an access token here can't log Antigravity out.
    let creds = read_json(&format!("{d}/acp_token.json"))?;
    let field = |k: &str| -> Result<String, Err> { Ok(quote_plus(text(key(&creds, k)?)?)) };
    let body = format!(
        "client_id={}&client_secret={}&refresh_token={}&grant_type=refresh_token",
        field("client_id")?,
        field("client_secret")?,
        field("refresh_token")?
    );
    let login = match request(
        text(key(&creds, "token_uri")?)?,
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(&body),
    ) {
        Err(ureq::Error::StatusCode(_)) => return other("updates after next Antigravity use"),
        r => serde_json::from_str::<Value>(&r.map_err(http_err)?)?,
    };
    let bearer = format!("Bearer {}", text(key(&login, "access_token")?)?);
    let call = |method: &str, payload: Value| {
        post_json(
            &format!("https://daily-cloudcode-pa.googleapis.com/v1internal:{method}"),
            &[("Authorization", &bearer), ("Content-Type", "application/json"), ("User-Agent", "antigravity")],
            &payload,
        )
    };
    let loaded = call("loadCodeAssist", json!({"metadata": {"ideType": "ANTIGRAVITY"}}))?;
    let project = loaded.get("cloudaicompanionProject").filter(|p| truthy(p)).or(creds.get("project_id"));
    let models = call("fetchAvailableModels", json!({"project": project}))?;
    // The real Claude & GPT numbers (weekly + 5h) are only in the summary; it's optional.
    let summary = call("retrieveUserQuotaSummary", json!({"project": project}))
        .and_then(|s| antigravity_summary(&s));
    let summary = match summary {
        Ok(l) => l,
        Err(e) => {
            eprintln!("leftovers: Antigravity quota summary failed: {}", diag(&e));
            vec![]
        }
    };
    let email = str_of(jwt(text(key(&login, "id_token")?)?)?.get("email"));
    let limits = antigravity_merge(antigravity_limits(key(&models, "models")?, now())?, summary);
    if limits.is_empty() {
        // An Ok with [] would wipe the cache and say "no active plan"; empty means no quota numbers came back.
        return other("Antigravity sent no quota numbers");
    }
    Ok((email, limits, None))
}

/// A summary bar ("Claude & GPT", "Claude & GPT 5h") replaces the fetchAvailableModels bar of its group.
fn antigravity_merge(mut limits: Vec<Value>, summary: Vec<Value>) -> Vec<Value> {
    limits.retain(|m| !summary.iter().any(|l| str_of(l.get("name")).starts_with(&str_of(m.get("name")))));
    limits.extend(summary);
    // A summary bucket with no fraction still replaced its group's model bar above: that quota is unknown.
    limits.retain(|l| l.get("unknown").is_none());
    limits
}

/// Like Python: an int fraction gives an int used, a float one a rounded float. A missing fraction
/// (or JSON null) is None: the quota is unknown, not "nothing left".
fn antigravity_used(fraction: Option<&Value>) -> Result<Option<(f64, Value)>, Err> {
    Ok(match fraction {
        None | Some(Value::Null) => None,
        Some(r) if r.is_i64() || r.is_u64() => {
            // saturate: a fraction outside 0..1 must not overflow i64 (the release build wraps)
            let u = 100i64.saturating_mul(1i64.saturating_sub(to_i64(r)));
            Some((u as f64, json!(u)))
        }
        Some(r) => {
            let u = 100.0 * (1.0 - num(r)?);
            Some((u, json!(round1(u))))
        }
    })
}

/// Gemini and the other vendors' models (Claude, GPT-OSS) have separate quotas: one bar each, from the
/// model with the least left.
fn antigravity_limits(models: &Value, now: f64) -> Result<Vec<Value>, Err> {
    let mut groups: Vec<(&str, f64, Value)> = vec![];
    for (k, m) in models.as_object().into_iter().flatten() {
        let Some(q) = m.get("quotaInfo").filter(|q| truthy(q)) else { continue };
        if !m.get("displayName").is_some_and(truthy) {
            continue; // tab_*/chat_* are completion internals, not models you pick
        }
        let name = if k.starts_with("gemini") { "Gemini" } else { "Claude & GPT" };
        // A model without remainingFraction has no known quota: skip it, don't read it as used up.
        let Some((used, shown)) = antigravity_used(q.get("remainingFraction"))? else { continue };
        let resets = ts(q.get("resetTime"))?;
        // A model whose reset passed prints as refilled (refill_passed): compare what will be shown.
        let used = if resets.is_some_and(|r| r > 0.0 && r <= now) { 0.0 } else { used };
        let slot = groups.iter().position(|g| g.0 == name);
        if slot.is_none_or(|i| used > groups[i].1) {
            let group = (name, used, json!({"name": name, "used": shown, "resets": resets}));
            match slot {
                Some(i) => groups[i] = group,
                None => groups.push(group),
            }
        }
    }
    Ok(["Gemini", "Claude & GPT"]
        .iter()
        .filter_map(|n| groups.iter().find(|g| g.0 == *n).map(|g| g.2.clone()))
        .collect())
}

/// retrieveUserQuotaSummary: one bar per bucket that applies ("Claude & GPT" weekly, "Claude & GPT 5h").
fn antigravity_summary(summary: &Value) -> Result<Vec<Value>, Err> {
    let mut limits = vec![];
    for group in summary.get("groups").and_then(Value::as_array).into_iter().flatten() {
        let gemini = group.get("displayName").and_then(Value::as_str).is_some_and(|s| s.contains("Gemini"));
        let base = if gemini { "Gemini" } else { "Claude & GPT" };
        for b in group.get("buckets").and_then(Value::as_array).into_iter().flatten() {
            if b.get("disabled").is_some_and(truthy) {
                continue; // e.g. the 5h bucket while the weekly one is used up
            }
            let window = b.get("window").and_then(Value::as_str).unwrap_or("weekly");
            let name = match window {
                "weekly" => base.to_string(),
                w => format!("{base} {w}"),
            };
            // A bucket without remainingFraction has no known quota: a marker, so antigravity_merge drops
            // the group's model bar too instead of letting it stand in for the real quota.
            let Some((_, shown)) = antigravity_used(b.get("remainingFraction"))? else {
                limits.push(json!({"name": name, "unknown": true}));
                continue;
            };
            let mut l = json!({"name": name, "used": shown, "resets": ts(b.get("resetTime"))?});
            if window == "weekly" {
                l["window"] = json!(7 * 86400); // the weekly quota window
            }
            limits.push(l);
        }
    }
    Ok(limits)
}

// ---------- OpenRouter ----------

/// One text column of every row of a read-only db (bytes read as lossy UTF-8).
fn sqlite_texts(db: &str, sql: &str) -> Result<Vec<String>, Err> {
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        r.get::<_, String>(0).or_else(|_| r.get::<_, Vec<u8>>(0).map(|b| String::from_utf8_lossy(&b).into_owned()))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The first row of `sqlite_texts`; None when there is no row.
fn sqlite_text(db: &str, sql: &str) -> Result<Option<String>, Err> {
    Ok(sqlite_texts(db, sql)?.into_iter().next())
}

/// opencode keeps the key it uses in its database (its auth.json copy can be an old dead one).
fn openrouter_key() -> Result<String, Err> {
    if let Some(k) = env::var("OPENROUTER_API_KEY").ok().filter(|k| !k.is_empty()) {
        return Ok(k);
    }
    let db = format!("{}/.local/share/opencode/opencode.db", home());
    if !Path::new(&db).exists() {
        return Err(Err::NotFound);
    }
    let Some(row) = sqlite_text(
        &db,
        "SELECT value FROM credential WHERE integration_id = 'openrouter' AND active ORDER BY time_updated DESC",
    )?
    else {
        return Err(Err::NotFound); // no OpenRouter key in opencode
    };
    Ok(text(key(&serde_json::from_str(&row)?, "key")?)?.to_string())
}

fn openrouter(_: &str) -> Fetch {
    let bearer = format!("Bearer {}", openrouter_key()?);
    let headers = [("Authorization", bearer.as_str())];
    let credits = get("https://openrouter.ai/api/v1/credits", &headers)?;
    let info = get("https://openrouter.ai/api/v1/key", &headers)?;
    Ok((String::new(), openrouter_limits(key(&credits, "data")?, key(&info, "data")?, now())?, None))
}

/// Money, not a plan: "used" still drives the bar, "value" is what the label shows instead of a percent.
fn money_bar(name: &str, total: f64, spent: f64, value: String, resets: Option<f64>) -> Value {
    let used = if total != 0.0 { json!(round1(100.0 * spent / total)) } else { json!(100) };
    json!({"name": name, "used": used, "resets": resets, "value": value})
}

fn openrouter_limits(credits: &Value, info: &Value, now: f64) -> Result<Vec<Value>, Err> {
    let total = num(key(credits, "total_credits")?)?;
    let spent = num(key(credits, "total_usage")?)?;
    let left = if total - spent > 0.0 { total - spent } else { 0.0 };
    let mut credits = money_bar("Credits", total, spent, format!("${left:.2} left"), None);
    if total == 0.0 {
        // a key that never had credits (free models only): "$0 of $0" is not a limit about to run
        // out, so like Nous' free credits it must not pin the panel at 0% or skew the best pick
        credits["extra"] = json!(true);
    }
    let mut out = vec![credits];
    // daily / weekly / monthly / None
    let period = match info.get("limit_reset").and_then(Value::as_str) {
        Some("daily") => Some("day"),
        Some("weekly") => Some("week"),
        Some("monthly") => Some("month"),
        _ => None,
    };
    if info.get("limit").is_some_and(truthy) {
        let limit = num(&info["limit"])?;
        let used = limit - num(key(info, "limit_remaining")?)?; // what OpenRouter enforces, BYOK included when it counts
        let name = period.map_or("Key limit".to_string(), |p| format!("Key this {p}"));
        let resets = next_reset(period, now);
        // no `window`: this is a spend cap on prepaid credits (pay-as-you-go money), not a plan
        // allowance, so no pace marker — same as the "Credits" bar above
        out.push(money_bar(&name, limit, used, format!("${:.2}/${}", used.min(limit).max(0.0), fmt_g(limit)), resets));
    }
    Ok(out)
}

// ---------- Mistral ----------

/// One `KEY=VALUE` from dotenv text (Vibe's `~/.vibe/.env` loader): optional `export ` prefix,
/// single/double quotes, an inline comment after an unquoted value.
fn dotenv_value(content: &str, want: &str) -> Option<String> {
    for line in content.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim() != want { continue }
        let v = v.trim();
        let q = v.chars().next();
        let inner = if q.is_some_and(|c| c == '"' || c == '\'') {
            v[1..].find(q.unwrap()).map(|i| &v[1..1 + i])
        } else if v.starts_with('#') {
            None // the value is only a comment
        } else {
            // python-dotenv ends an unquoted value at a comment introduced by whitespace (space or tab)
            let cut = v.match_indices('#').find(|(i, _)| v[..*i].ends_with(|c: char| c.is_whitespace()));
            Some(cut.map_or(v, |(i, _)| v[..i].trim_end()))
        };
        return inner.filter(|s| !s.is_empty()).map(str::to_string);
    }
    None
}

/// The La Plateforme API key, resolved in Vibe's own order: the shell env, `~/.vibe/.env`, then the
/// OS keyring (service `ai.mistral.vibe`, legacy `vibe`, username `MISTRAL_API_KEY` — `secret-tool`
/// reads the same Secret Service Vibe's keyring backend uses). None for an OIDC login.
fn mistral_key() -> Option<String> {
    if let Some(k) = env::var("MISTRAL_API_KEY").ok().filter(|k| !k.is_empty()) {
        return Some(k);
    }
    if let Ok(content) = fs::read_to_string(format!("{}/.vibe/.env", home())) {
        if let Some(k) = dotenv_value(&content, "MISTRAL_API_KEY") {
            return Some(k);
        }
    }
    // the same kill switch Vibe's own keyring module honours, so tests can run hermetically
    if env::var("VIBE_TEST_DISABLE_KEYRING").ok().as_deref() == Some("1") {
        return None;
    }
    #[cfg(unix)]
    for service in ["ai.mistral.vibe", "vibe"] {
        // a locked or empty collection just exits non-zero; the cap keeps a hung D-Bus off the refresh
        if let Ok((out, _)) = cmd_run("secret-tool", &["lookup", "service", service, "username", "MISTRAL_API_KEY"], Duration::from_secs(5)) {
            let k = out.trim();
            if !k.is_empty() {
                return Some(k.to_string());
            }
        }
    }
    // Windows: Vibe's keyring backend stores the key in the Credential Manager there.
    #[cfg(windows)]
    if let Some(k) = credman_mistral_key() {
        return Some(k);
    }
    None
}

/// The Credential Manager entry `ai.mistral.vibe` / `MISTRAL_API_KEY` via `CredReadW` (advapi32,
/// a small FFI like the tray's `extern` blocks — no extra crate). Python keyring (Vibe's keyring)
/// stores it under the target `ai.mistral.vibe` with that user name, or under
/// `MISTRAL_API_KEY@ai.mistral.vibe` when the plain target holds another user. The credential
/// blob is UTF-16LE text. The key is never logged.
#[cfg(windows)]
fn credman_mistral_key() -> Option<String> {
    use std::ffi::c_void;
    // the CREDENTIALW layout (wincred.h); only the fields read here matter
    #[repr(C)]
    struct CredentialW {
        flags: u32,
        cred_type: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: [u32; 2], // FILETIME
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredReadW(target: *const u16, cred_type: u32, reserved: u32, out: *mut *mut CredentialW) -> i32;
        fn CredFree(buffer: *const c_void);
    }
    const CRED_TYPE_GENERIC: u32 = 1;

    /// A NUL-terminated UTF-16 string from Windows.
    unsafe fn widestr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0;
        // SAFETY: p points at a NUL-terminated UTF-16 string owned by the caller.
        while unsafe { *p.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: len counts the u16s up to the NUL.
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
    }

    /// The key stored at `target`, when its user name is `MISTRAL_API_KEY` (or any, for `None`).
    fn read(target: &str, user: Option<&str>) -> Option<String> {
        let target: Vec<u16> = target.encode_utf16().chain([0]).collect();
        let mut cred: *mut CredentialW = std::ptr::null_mut();
        // SAFETY: target is a valid NUL-terminated UTF-16 string; on success cred is a heap
        // CREDENTIALW that must be released with CredFree.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) } == 0 || cred.is_null() {
            return None;
        }
        // SAFETY: cred came from a successful CredReadW and is freed below, once.
        let (blob, size, name) = unsafe { ((*cred).credential_blob, (*cred).credential_blob_size, (*cred).user_name) };
        let user_ok = user.is_none_or(|u| unsafe { widestr(name) } == u);
        let found = if user_ok && !blob.is_null() && size >= 2 {
            // SAFETY: blob points at `size` bytes owned by cred. Read as bytes (no u16 alignment
            // assumption), then decode UTF-16LE.
            let bytes = unsafe { std::slice::from_raw_parts(blob, size as usize) };
            let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            Some(String::from_utf16_lossy(&units)).filter(|k| !k.is_empty())
        } else {
            None
        };
        // SAFETY: cred was returned by CredReadW; free it exactly once.
        unsafe { CredFree(cred as *const c_void) };
        found
    }

    read("ai.mistral.vibe", Some("MISTRAL_API_KEY")).or_else(|| read("MISTRAL_API_KEY@ai.mistral.vibe", None))
}

/// ISO 4217 -> the symbol the billing page shows; anything else keeps its code.
fn currency_symbol(code: &str) -> String {
    match code {
        "EUR" => "€".to_string(),
        "USD" => "$".to_string(),
        "GBP" => "£".to_string(),
        "JPY" => "¥".to_string(),
        other => format!("{other} "),
    }
}

/// The two monthly money budgets of `GET /v1/billing/budget` — the billing page's "Included Vibe
/// usage" / "Included API usage" meters. Each budget's `usage_percentage` is 0-100 of
/// `initial_budget` in `currency`, resetting at `reset_at` (the 1st of the next month).
fn mistral_limits(budget: &Value, now: f64) -> Result<Vec<Value>, Err> {
    let mut out = vec![];
    for (k, name) in [("vibe_budget", "Vibe"), ("api_budget", "API")] {
        let d = key(budget, k)?;
        if d.is_null() {
            continue; // no budget derived for this pool
        }
        let pct = num(key(d, "usage_percentage")?)?;
        let total = num(key(d, "initial_budget")?)?;
        let resets = reset_secs(d.get("reset_at")).filter(|r| *r > 0.0).or_else(|| next_reset(Some("month"), now));
        // the monthly budget is a calendar month: from the 1st of this month to the reset
        let window = resets.and_then(|r| month_window(r, now));
        match d.get("currency").and_then(Value::as_str).filter(|_| total > 0.0) {
            Some(cur) => {
                let spent = total * pct / 100.0;
                let sym = currency_symbol(cur);
                let mut bar = money_bar(name, total, spent, format!("{sym}{spent:.2}/{sym}{}", fmt_g(total)), resets);
                if let Some(w) = window {
                    bar["window"] = json!(w);
                }
                out.push(bar);
            }
            // currency null / budget 0: no money could be derived — unknown, not 0% used
            None => {
                let mut bar = json!({"name": name, "used": null, "resets": resets, "value": "no budget"});
                if let Some(w) = window {
                    bar["window"] = json!(w);
                }
                out.push(bar);
            }
        }
    }
    Ok(out)
}

fn mistral(_: &str) -> Fetch {
    let Some(key) = mistral_key() else {
        // OIDC login: no API key, and the billing API is the only source of the Vibe/API bars
        return Err(Err::NotFound);
    };
    let bearer = format!("Bearer {key}");
    let headers = [("Authorization", bearer.as_str())];
    // Documented in Mistral's public OpenAPI spec (tag beta.billing: billing_api_public_get_budget):
    // a standard API key is enough. The console's own admin.mistral.ai routes need a browser
    // session; the Admin API is Enterprise-only.
    let budget = match request("https://api.mistral.ai/v1/billing/budget", &headers, None) {
        Ok(body) => serde_json::from_str::<Value>(&body)?,
        Err(ureq::Error::StatusCode(403)) => {
            // the key lacks see_org_inference_usage: an error row, so cached budgets stay visible
            // with "last known numbers · HTTP Error 403" (no key at all stays NotFound/hidden)
            return Err(http_err(ureq::Error::StatusCode(403)));
        }
        Err(e) => return Err(http_err(e)),
    };
    // The fallback reset must be tied to the instant the usage was measured, so `now` is read right
    // after the budget reply: a fetch crossing midnight UTC on the 1st must neither give the new
    // period's measurement an already-passed reset (refill_passed would zero it) nor the old
    // period's usage a reset one month too late.
    let now = now();
    Ok((String::new(), mistral_limits(&budget, now)?, None))
}

fn mistral_dirs() -> Vec<String> {
    vec!["mistral".into()]
}

// ---------- OpenCode ----------

fn opencode(_: &str) -> Fetch {
    let db = format!("{}/.local/share/opencode/opencode.db", home());
    if !Path::new(&db).exists() {
        return Err(Err::NotFound);
    }
    // A Console login without a Go plan and a separate Go key can both be active: try every one, newest first.
    let rows = sqlite_texts(
        &db,
        "SELECT value FROM credential WHERE integration_id IN ('opencode','opencode-go') AND active ORDER BY time_updated DESC",
    )?;
    let mut expired = false;
    let mut failed: Option<Err> = None;
    for row in rows {
        let Ok((token, org)) = serde_json::from_str::<Value>(&row).map_err(Err::from).and_then(|v| opencode_login(&v)) else {
            continue; // an odd row must not hide a good one
        };
        let bearer = format!("Bearer {token}");
        let mut headers: Vec<(&str, &str)> = vec![("Authorization", bearer.as_str())];
        if let Some(org) = &org {
            headers.push(("x-opencode-org-id", org.as_str()));
        }
        let step = match request("https://opencode.ai/zen/go/v1/usage", &headers, None) {
            Err(ureq::Error::StatusCode(403)) => OpencodeRow::NoPlan, // this login has no Go plan
            Err(ureq::Error::StatusCode(401)) => OpencodeRow::Expired,
            Err(e) => OpencodeRow::Failed(http_err(e)),
            Ok(body) => match serde_json::from_str::<Value>(&body).map_err(Err::from).and_then(|v| opencode_limits(&v)) {
                Ok(limits) => OpencodeRow::Ready(limits),
                Err(e) => OpencodeRow::Failed(e),
            },
        };
        // A 500 or a dropped connection on the newest login must not hide an older one that works.
        if let Some(limits) = opencode_step(step, &mut expired, &mut failed) {
            return Ok((String::new(), limits, None));
        }
    }
    opencode_done(expired, failed).map(|limits| (String::new(), limits, None))
}

/// One saved OpenCode credential's usage call, before the loop decides to keep looking.
enum OpencodeRow {
    Ready(Vec<Value>),
    NoPlan,
    Expired,
    Failed(Err),
}

/// `Some` when this row has the numbers to show. Other outcomes are remembered for `opencode_done`.
fn opencode_step(step: OpencodeRow, expired: &mut bool, failed: &mut Option<Err>) -> Option<Vec<Value>> {
    match step {
        OpencodeRow::Ready(v) => Some(v),
        OpencodeRow::NoPlan => None,
        OpencodeRow::Expired => {
            *expired = true;
            None
        }
        OpencodeRow::Failed(e) => {
            *failed = Some(e);
            None
        }
    }
}

/// No row worked. A transport or server error beats "login expired", which beats hiding the provider.
fn opencode_done(expired: bool, failed: Option<Err>) -> Result<Vec<Value>, Err> {
    if let Some(e) = failed {
        Err(e)
    } else if expired {
        other("updates after next opencode use")
    } else {
        Err(Err::NotFound)
    }
}

fn opencode_dirs() -> Vec<String> {
    vec!["opencode".into()]
}

/// The saved credential row: an OAuth login has `access`, an API key has `key`; the org id is optional.
fn opencode_login(v: &Value) -> Result<(String, Option<String>), Err> {
    let token = v
        .get("access")
        .and_then(Value::as_str)
        .or_else(|| v.get("key").and_then(Value::as_str))
        .ok_or_else(|| Err::Missing("key".into()))?
        .to_string();
    let org = v.get("metadata").and_then(|m| m.get("orgID")).and_then(Value::as_str).map(String::from);
    Ok((token, org))
}

fn opencode_limits(data: &Value) -> Result<Vec<Value>, Err> {
    let usage = key(data, "usage")?;
    // `{"usage": null}` is a broken reply, not "no plan": let the loop try the next login and keep the cache.
    if !usage.is_object() {
        return Err(Err::Missing("usage".into()));
    }
    let mut limits = vec![];
    for (k, name) in [("rolling", "5h"), ("weekly", "Weekly"), ("monthly", "Monthly")] {
        if let Some(w) = usage.get(k).filter(|w| truthy(w)) {
            let used = if w.get("status").and_then(Value::as_str) == Some("rate-limited") {
                json!(100)
            } else {
                key(w, "percent")?.clone()
            };
            limits.push(json!({"name": name, "used": used, "resets": reset_secs(w.get("resetsAt"))}));
        }
    }
    // `{"usage": {}}` (no window keys at all) is a changed reply, not "no plan": error so the loop
    // tries the next login and the cache is kept — an Ok with [] would say "no active plan" and wipe it.
    if limits.is_empty() {
        return Err(Err::Missing("usage windows".into()));
    }
    Ok(limits)
}

// ---------- fx ----------

fn fx(_: &str) -> Fetch {
    fx_with(&format!("{}/.fx/auth.json", home()), "fx")
}

fn fx_with(auth: &str, prog: &str) -> Fetch {
    if !Path::new(auth).exists() {
        return Err(Err::NotFound);
    }
    // Logged in but `fx` not on the widget's PATH: an ordinary error, so the cached bars stay visible.
    let (out, ok) = match cmd_stdout_status(prog, &["credits"]) {
        Err(Err::NotFound) => return other("fx CLI not found"),
        Err(e) => return Err(e),
        Ok(v) => v,
    };
    match fx_limits(&out) {
        Ok(limits) => Ok((String::new(), limits, None)),
        // The CLI failed and printed no numbers: don't call that a changed output shape.
        Err(Err::Missing(_)) if !ok => other("fx credits failed"),
        Err(e) => Err(e),
    }
}

fn fx_dirs() -> Vec<String> {
    vec!["fx".into()]
}

/// `fx credits` prints `[credits] balance=4.717307997` / `[credits] used=0.282692003` lines.
/// A failure is `[credits] error: …` or `[credits] no data returned by gateway` and no numbers.
fn fx_limits(out: &str) -> Result<Vec<Value>, Err> {
    let mut balance = None;
    let mut used = None;
    let mut cli_error = false; // a raw `[credits] error: …` line: its text is untrusted
    let mut no_data = false;
    for line in out.lines() {
        let Some(rest) = line.strip_prefix("[credits] ") else { continue };
        if let Some(msg) = rest.strip_prefix("error:") {
            if !msg.trim().is_empty() {
                cli_error = true;
            }
            continue;
        }
        if rest.trim() == "no data returned by gateway" {
            no_data = true;
            continue;
        }
        let Some((k, v)) = rest.split_once('=') else { continue };
        match k {
            "balance" => balance = v.trim().parse::<f64>().ok(),
            "used" => used = v.trim().parse::<f64>().ok(),
            _ => {}
        }
    }
    let (Some(balance), Some(used)) = (balance, used) else {
        // The gateway's own `error:` text can hold anything (a token in its message) and the card
        // shows `error` unblurred, so it never becomes the error text: only the fixed literal does.
        if no_data {
            return other("no data returned by gateway");
        }
        if cli_error {
            return other("fx credits failed");
        }
        return Err(if balance.is_none() { Err::Missing("balance".into()) } else { Err::Missing("used".into()) });
    };
    Ok(vec![money_bar("Credits", balance + used, used, format!("${:.2} left", balance.max(0.0)), None)])
}

// ---------- Kiro ----------

/// kiro-cli's database candidates, first existing one wins. Native Windows kiro-cli 2.x keeps it
/// in `%LOCALAPPDATA%\Kiro-Cli`, older builds in `%APPDATA%\kiro-cli`; elsewhere `~/.local/share`.
fn kiro_dbs() -> Vec<String> {
    #[cfg(windows)]
    {
        let mut v = Vec::new();
        if let Some(d) = env::var("LOCALAPPDATA").ok().filter(|d| !d.is_empty()) {
            v.push(format!(r"{d}\Kiro-Cli\data.sqlite3"));
        }
        if let Some(d) = env::var("APPDATA").ok().filter(|d| !d.is_empty()) {
            v.push(format!(r"{d}\kiro-cli\data.sqlite3"));
        }
        v
    }
    #[cfg(not(windows))]
    vec![format!("{}/.local/share/kiro-cli/data.sqlite3", home())]
}

fn kiro(_: &str) -> Fetch {
    let Some(db) = kiro_dbs().into_iter().find(|p| Path::new(p).exists()) else {
        return Err(Err::NotFound);
    };
    let Some(row) = sqlite_text(&db, "SELECT value FROM auth_kv WHERE key = 'kirocli:social:token'")? else {
        return Err(Err::NotFound);
    };
    let v: Value = serde_json::from_str(&row)?;
    let (token, arn) = kiro_login(&v)?;
    let bearer = format!("Bearer {token}");
    let data = get(
        &format!(
            "https://q.us-east-1.amazonaws.com/getUsageLimits?origin=KIRO_CLI&profileArn={}&resourceType=AGENTIC_REQUEST",
            quote_plus(arn)
        ),
        &[("Authorization", bearer.as_str())],
    )?;
    Ok((String::new(), kiro_limits(&data, now())?, None))
}

fn kiro_login(v: &Value) -> Result<(&str, &str), Err> {
    fresh(login_expiry(v)?, "kiro-cli")?;
    Ok((login_text(v, "access_token")?, login_text(v, "profile_arn")?))
}

fn kiro_dirs() -> Vec<String> {
    vec!["kiro".into()]
}

fn kiro_limits(data: &Value, now: f64) -> Result<Vec<Value>, Err> {
    let mut limits = vec![];
    let items = key(data, "usageBreakdownList")?.as_array().ok_or_else(|| Err::Missing("usageBreakdownList".into()))?;
    for item in items {
        let used = item.get("currentUsageWithPrecision").and_then(Value::as_f64).or_else(|| item.get("currentUsage").and_then(Value::as_f64));
        let limit = item.get("usageLimitWithPrecision").and_then(Value::as_f64).or_else(|| item.get("usageLimit").and_then(Value::as_f64));
        let (Some(used), Some(limit)) = (used, limit) else { continue };
        let name = item.get("displayNamePlural").and_then(Value::as_str).unwrap_or("Credits");
        let resets = reset_secs(item.get("nextDateReset")).filter(|r| *r > 0.0);
        let mut bar = money_bar(name, limit, used, format!("{}/{}", fmt_g(used.min(limit).max(0.0)), fmt_g(limit)), resets);
        // the plan's credits reset at 00:00 UTC on the 1st (a calendar month, like Mistral's
        // budgets): report the window so the bar gets a pace marker
        if let Some(w) = resets.and_then(|r| month_window(r, now)) {
            bar["window"] = json!(w);
        }
        limits.push(bar);
        if let Some(ft) = item.get("freeTrialInfo").filter(|f| f.is_object() && f.get("freeTrialStatus").and_then(Value::as_str) == Some("ACTIVE")) {
            let t_used = ft.get("currentUsageWithPrecision").and_then(Value::as_f64).or_else(|| ft.get("currentUsage").and_then(Value::as_f64));
            let t_limit = ft.get("usageLimitWithPrecision").and_then(Value::as_f64).or_else(|| ft.get("usageLimit").and_then(Value::as_f64));
            if let (Some(tu), Some(tl)) = (t_used, t_limit) {
                limits.push(money_bar("Trial credits", tl, tu, format!("{}/{}", fmt_g(tu.min(tl).max(0.0)), fmt_g(tl)), None)); // expiry isn't a reset: Bar would show an expired trial as refilled
            }
        }
    }
    // A non-empty list whose items carry no usage numbers is a changed format, not "no plan":
    // error so the cache is kept — an Ok with [] would say "no active plan" and wipe it.
    if !items.is_empty() && limits.is_empty() {
        return Err(Err::Missing("usage numbers in usageBreakdownList".into()));
    }
    Ok(limits)
}

// ---------- Nous ----------

/// Hermes' docs name this command for a login the portal refused.
const NOUS_SIGNED_OUT: &str = "signed out, run \"hermes auth add nous\" to sign in again";

/// Hermes' `auth.json`: `$HERMES_HOME` when set, else `%LOCALAPPDATA%\hermes` on Windows (where
/// Hermes keeps its state natively) and `~/.hermes` elsewhere.
fn hermes_auth_path() -> String {
    if let Some(h) = env::var("HERMES_HOME").ok().filter(|h| !h.is_empty()) {
        return format!("{h}/auth.json");
    }
    #[cfg(windows)]
    {
        let la = env::var("LOCALAPPDATA").unwrap_or_default();
        format!(r"{la}\hermes\auth.json")
    }
    #[cfg(not(windows))]
    format!("{}/.hermes/auth.json", home())
}

fn nous(_: &str) -> Fetch {
    nous_at(&hermes_auth_path())
}

/// nous() with the login file as a parameter, so tests can use a made-up one.
fn nous_at(path: &str) -> Fetch {
    let auth = read_json(path)?;
    let Some(n) = auth.get("providers").and_then(|p| p.get("nous")).filter(|n| n.is_object()) else {
        return Err(Err::NotFound);
    };
    // The portal refused this login: Hermes drops the tokens and keeps this note (same rule as its own
    // _terminal_quarantine_marker).
    if !truthy(&n["access_token"]) && !truthy(&n["refresh_token"]) && truthy(&n["last_auth_error"]["relogin_required"]) {
        return other(NOUS_SIGNED_OUT);
    }
    // Nobody is signed in: the guest Hermes makes for its connectors and its free trial (which has a
    // token). Same rule as its own is_guest_state; a real sign-in replaces the whole entry.
    if n["auth_method"] == "anonymous" {
        return Err(Err::NotFound);
    }
    // Only the bearer token goes to the portal. Without a local expiry, let the reply
    // decide whether it still works. A known expired or malformed expiry still stops here.
    if n.get("expires_at").is_some() {
        fresh(login_expiry(n)?, "hermes")?;
    }
    let base = n.get("portal_base_url").and_then(Value::as_str).unwrap_or("https://portal.nousresearch.com").trim_end_matches('/');
    let bearer = format!("Bearer {}", login_text(n, "access_token")?);
    let data = get(&format!("{base}/api/oauth/account"), &[("Authorization", bearer.as_str()), ("Accept", "application/json")])?;
    Ok((String::new(), nous_limits(&data)?, None))
}

fn nous_dirs() -> Vec<String> {
    vec!["nous".into()]
}

fn nous_limits(data: &Value) -> Result<Vec<Value>, Err> {
    if let Some(gauges) = data.get("usage_window").and_then(|u| u.get("gauges")).and_then(Value::as_array).filter(|g| !g.is_empty()) {
        let mut limits = vec![];
        for g in gauges {
            let Some(used_bp) = g.get("used_bp").and_then(Value::as_f64) else { continue };
            let name = g.get("label").and_then(Value::as_str).or_else(|| g.get("id").and_then(Value::as_str)).unwrap_or("Usage");
            let mut bar = json!({"name": name, "used": json!(round1(used_bp / 100.0)), "resets": reset_secs(g.get("resets_at_ms"))});
            if g.get("scope").and_then(Value::as_str) == Some("top_tier") {
                bar["extra"] = json!(true); // only top-tier models stop at this one: others stay usable
            }
            limits.push(bar);
        }
        // Gauges present but none with a numeric used_bp is a changed format, not "no plan":
        // error so the cache is kept — an Ok with [] would say "no active plan" and wipe it.
        if limits.is_empty() {
            return Err(Err::Missing("gauges with used_bp".into()));
        }
        return Ok(limits);
    }
    // credits fallback: a free-model account with $0 must not drag the panel to 0%, hence extra
    let sub = key(data, "subscription")?;
    let purchased = data.get("purchased_credits_remaining").and_then(Value::as_f64).unwrap_or(0.0);
    let left = sub.get("credits_remaining").and_then(Value::as_f64).unwrap_or(0.0) + purchased;
    let monthly = sub.get("monthly_credits").and_then(Value::as_f64).unwrap_or(0.0);
    let total = monthly + purchased;
    let spent = (total - left).max(0.0);
    let resets = if monthly > 0.0 { ts(sub.get("current_period_end"))? } else { None };
    let mut bar = money_bar("Credits", total, spent, format!("${left:.2} left"), resets);
    bar["extra"] = json!(true);
    Ok(vec![bar])
}

// ---------- accounts ----------

/// Account dirs set up as provider instances in T3 Code (Settings > Providers).
fn t3(driver: &str, keys: &[&str]) -> Vec<String> {
    let Ok(settings) = read_json(&format!("{}/.t3/userdata/settings.json", home())) else { return vec![] };
    t3_instances(&settings, driver, keys)
}

/// The filter over already-parsed settings, so tests can pass synthetic ones.
fn t3_instances(settings: &Value, driver: &str, keys: &[&str]) -> Vec<String> {
    let Some(instances) = settings.get("providerInstances").and_then(Value::as_object) else { return vec![] };
    instances
        .values()
        .filter(|i| i.get("driver").and_then(Value::as_str) == Some(driver))
        .flat_map(|i| {
            keys.iter().filter_map(move |k| {
                i.get("config")?.get(*k)?.as_str().filter(|s| !s.is_empty()).map(expanduser)
            })
        })
        .collect()
}

/// Python glob `<parent>/<prefix>?*/`: directories named <prefix> plus at least one more character.
fn dirs_with_prefix(parent: &str, prefix: &str) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(prefix) && n.len() > prefix.len() && Path::new(parent).join(n).is_dir())
        .collect();
    v.sort();
    v.into_iter().map(|n| format!("{parent}/{n}")).collect()
}

/// Python glob `<parent>/*/<sub>/`.
fn star_sub(parent: &str, sub: &str) -> Vec<String> {
    subdirs(Path::new(parent))
        .into_iter()
        .map(|p| p.join(sub))
        .filter(|p| p.is_dir())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

fn env_dir(name: &str) -> String {
    env::var(name).unwrap_or_default()
}

fn claude_dirs() -> Vec<String> {
    let h = home();
    let mut v = vec![env_dir("CLAUDE_CONFIG_DIR"), format!("{h}/.claude")];
    v.extend(dirs_with_prefix(h, ".claude"));
    v.extend(t3("claudeAgent", &["homePath"]));
    v
}

fn codex_dirs() -> Vec<String> {
    let h = home();
    let mut v = vec![env_dir("CODEX_HOME"), format!("{h}/.codex")];
    v.extend(dirs_with_prefix(h, ".codex"));
    v.extend(t3("codex", &["homePath", "shadowHomePath"]));
    // ChatGPT accounts added with T3 Code's own login button
    v.extend(star_sub(&format!("{h}/.t3/userdata/providers/codex"), "shadow"));
    v
}

fn grok_dirs() -> Vec<String> {
    vec![format!("{}/.grok", home())]
}

/// T3 Code's Antigravity provider keeps its Google login here.
fn antigravity_dirs() -> Vec<String> {
    star_sub(&format!("{}/.t3/userdata/providers/antigravity", home()), "antigravity-acp")
}

fn openrouter_dirs() -> Vec<String> {
    vec!["openrouter".into()] // one account, found by openrouter_key()
}

/// Error text that is safe to show on the card and print to stderr. Parser messages (num(), text(),
/// ts(), ts_str(), …) quote the reply's values, which can hold an email or token, and so can a CLI's
/// own error line, so only complete known-safe messages get through; everything else reads as
/// "unexpected value in the reply". Affix checks are deliberately NOT used: a raw message that
/// merely ends with " timed out" (e.g. fx's `[credits] error: … timed out`) would pass them. The
/// one prefix kept is http_err's own format, built only from the status code and its canonical
/// reason — never from reply data.
fn clean_other(m: &str) -> String {
    let safe = m.starts_with("HTTP Error ")
        || matches!(
            m,
            "updates after next claude use" | "updates after next codex use" | "updates after next grok use"
                | "updates after next kiro-cli use" | "updates after next hermes use"
                | "updates after next opencode use" | "updates after next Antigravity use"
                | "couldn't connect" | "timed out" | CURSOR_MONTHLY | NOUS_SIGNED_OUT | CLAUDE_SIGNED_OUT
                | "fx timed out" | "fx CLI not found" | "fx credits failed" | "no data returned by gateway"
                | "crashed while reading the reply" | "Antigravity CLI didn't answer"
                | "Antigravity sent no quota numbers" | "output too large"
        );
    if safe { m.to_string() } else { "unexpected value in the reply".into() }
}

/// Short error text for the widget; a bare missing key would just print the key.
fn why(name: &str, e: &Err) -> String {
    match e {
        Err::Missing(k) => format!("{name} changed its usage page (no {k})"),
        Err::LoginField(_) => diag(e),
        // The stdout `error` is shown unblurred on the card and in the tray, so it gets the same
        // cleaning as stderr: no raw reply values (an email or token) in it.
        Err::Other(m) => clean_other(m),
        Err::NotFound => "No such file or directory".into(),
        Err::Limited(_) | Err::Paused(_) => "HTTP Error 429: Too Many Requests".into(),
        Err::Recent => "no active plan".into(), // shown only when that read had no limits (see row)
    }
}

/// For stderr diagnostics: the error kind only, via the same safe-message rule as the card.
fn diag(e: &Err) -> String {
    match e {
        Err::Missing(k) => format!("no {k}"),
        Err::LoginField(k) => format!("missing or invalid {k} in saved login"),
        Err::Other(m) => clean_other(m),
        Err::NotFound => "not found".into(),
        Err::Limited(_) | Err::Paused(_) | Err::Recent => "not asked".into(),
    }
}

/// Migrate pre-rename cache keys ("Grok:<dir>" -> "Grok Build:<dir>").
fn migrate_cache(cache: &mut Map<String, Value>) {
    let old_keys: Vec<String> = cache.keys().filter(|k| k.starts_with("Grok:")).cloned().collect();
    for old in old_keys {
        if let Some(val) = cache.remove(&old) {
            let new = format!("Grok Build:{}", &old["Grok:".len()..]);
            cache.entry(new).or_insert(val);
        }
    }
}

/// Provider names after a --skip arg (comma separated); their logins and APIs are never touched.
pub fn skipped(argv: &[String]) -> HashSet<String> {
    for (i, a) in argv.iter().enumerate() {
        if a == "--skip" && i + 1 < argv.len() {
            return argv[i + 1]
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| if s == "Grok" { "Grok Build".into() } else { s.into() })
                .collect();
        }
    }
    HashSet::new()
}

// ---------- cache ----------

/// The cached numbers from the last good run; an unreadable or non-object file is just an empty cache.
fn cache_read(path: &str) -> Map<String, Value> {
    fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Exclusive lock beside the cache. Held only around the final read-modify-write, not the fetches.
fn cache_lock(path: &str) -> io::Result<fs::File> {
    if let Some(dir) = Path::new(path).parent() {
        if !dir.as_os_str().is_empty() {
            fs::create_dir_all(dir)?;
        }
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(format!("{path}.lock"))
}

/// Re-read the cache, migrate old keys, and apply this run's updates. Two widgets used to each
/// write the snapshot they had read at the start, so the slower one dropped the other's numbers.
fn cache_merge(path: &str, updates: &Map<String, Value>) {
    let guard = cache_lock(path).ok();
    if let Some(guard) = &guard {
        // A stuck holder (e.g. a suspended widget) must not stop this run printing its numbers:
        // wait ~2 s, then skip this write rather than race it. Can't lock at all: write anyway.
        let mut tries = 0;
        while let Err(fs::TryLockError::WouldBlock) = guard.try_lock() {
            tries += 1;
            if tries >= 100 {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let mut cache = cache_read(path);
    migrate_cache(&mut cache);
    for (k, v) in updates {
        let mut v = v.clone();
        // Only the same account's entry: another login may have been saved under this dir since.
        let stored = cache.get(k).filter(|c| {
            let (id, id_expected) = row_cache_id(k);
            same_account(c, v.get("account"), id.as_deref(), id_expected)
        });
        // Another helper read it after we did, and merged first: the newer numbers stay. (A time
        // still to come is a clock set back, and must not block every later update.)
        let read = |e: &Value| e.get("fetched").and_then(Value::as_f64);
        if stored.and_then(read).zip(read(&v)).is_some_and(|(theirs, ours)| ours < theirs && theirs <= now()) {
            continue;
        }
        // An update with no `tickets` (Codex session-log fallback) keeps the newest stored count.
        if let (Some(o), Some(t)) = (v.as_object_mut(), stored.and_then(|c| c.get("tickets"))) {
            o.entry("tickets").or_insert_with(|| t.clone());
        }
        cache.insert(k.clone(), v);
    }
    let _ = cache_write(path, &cache);
    if let Some(guard) = &guard {
        let _ = guard.unlock();
    }
}

/// Write then rename: a second widget reading mid-write would see half a file and drop the whole cache.
/// Best effort (the Python crashed here when the cache dir couldn't be made).
fn cache_write(path: &str, cache: &Map<String, Value>) -> io::Result<()> {
    if let Some(dir) = Path::new(path).parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = format!("{path}.{}", std::process::id());
    use std::io::Write;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    // 0600: it holds account emails. (Windows: the profile dir is already private to the user.)
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    // Any error in this block — not only the rename (an antivirus or indexer holding the cache on
    // Windows, a full disk mid-write) — must not leave the temp file behind: it holds account
    // emails, and each tray run has its own pid, so they would pile up in ~/.cache.
    let res = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(serde_json::to_string(cache)?.as_bytes())?;
        f.sync_all()?; // the rename must not publish a not-yet-flushed file
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Clamp a numeric `used` to 0..100 once, where the rows are built: a provider sending 120 or -5
/// (a fraction over 1, spent over total) must not draw a bar wider than its track or a negative
/// remaining. A null `used` (no measurement) stays null.
fn clamp_used(limits: &mut [Value]) {
    for l in limits.iter_mut() {
        if let Some(o) = l.as_object_mut() {
            if let Some(u) = o.get("used").and_then(Value::as_f64) {
                let c = u.clamp(0.0, 100.0);
                if c != u {
                    o.insert("used".into(), json!(c));
                }
            }
        }
    }
}

/// Printed JSON only: a limit with a numeric `used` whose reset has passed reads as refilled (used 0),
/// like main.qml does for the panel. The cache keeps the real numbers, so the next fetch can compare
/// against them. A null `used` (no measurement, e.g. OpenCode's percent null) stays null: writing 0
/// would fabricate a reading. A `0` (or negative) reset means "no reset", matching the widget and tray.
fn refill_passed(limits: &mut Value, now: f64) {
    for l in limits.as_array_mut().into_iter().flatten() {
        // Both displays interpret any nonzero timestamp in the past as a refill.
        if l.get("resets")
            .and_then(Value::as_f64)
            .is_some_and(|r| r < 0.0)
        {
            l["resets"] = Value::Null;
        }
        let numeric = l.get("used").is_some_and(Value::is_number);
        if numeric && l.get("resets").and_then(Value::as_f64).is_some_and(|r| r > 0.0 && r <= now) {
            if let Some(o) = l.as_object_mut() {
                o.insert("used".into(), json!(0));
                o.remove("value"); // a cached "$20.00/$20" value would contradict used 0
            }
        }
    }
}

/// Codex's session-log fallback reports as a success but carries no ticket count, unlike a live
/// Codex fetch; every other provider returns None on a fresh fetch too, so name + no count marks
/// exactly that stale row (printed JSON only — the cache keeps the real numbers).
fn row_is_stale(name: &str, tickets: &Option<i64>) -> bool {
    name == "Codex" && tickets.is_none()
}

type Provider = (&'static str, fn(&str) -> Fetch, fn() -> Vec<String>);
const PROVIDERS: [Provider; 10] = [
    ("Claude", claude, claude_dirs),
    ("Codex", codex, codex_dirs),
    ("Grok Build", grok, grok_dirs),
    ("Antigravity", antigravity, antigravity_dirs),
    ("OpenRouter", openrouter, openrouter_dirs),
    ("Mistral", mistral, mistral_dirs),
    ("OpenCode", opencode, opencode_dirs),
    ("fx", fx, fx_dirs),
    ("Kiro", kiro, kiro_dirs),
    ("Nous", nous, nous_dirs),
];

/// Every provider the helper knows, in fetch order (the tray's Settings window lists them).
pub fn provider_names() -> impl Iterator<Item = &'static str> {
    PROVIDERS.iter().map(|p| p.0)
}

/// A short tag for a cache identity. Stable for one process run is enough: the widget's refill
/// history lives in memory, and the tray only compares rows from the same refresh.
fn who_tag(id: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    format!("{:x}", h.finish())
}

/// A fetch thread's row. A panic (a parser meeting a reply shape it didn't expect) becomes that
/// account's error, so its cached numbers still show and the other accounts are unaffected —
/// the tray app runs this in-process and must not die with it.
fn joined(name: &'static str, d: &str, row: std::thread::Result<(&'static str, String, Fetch)>) -> (&'static str, String, Fetch) {
    row.unwrap_or_else(|_| (name, d.to_string(), other("crashed while reading the reply")))
}

/// The limits a stale (session-log) row shows: the same account's cached limits when the cache
/// entry is a live fetch (it carries `fetched`) and the log line isn't newer, else the log's own
/// numbers. A newer line means the usage page has been failing while codex itself kept working.
/// Either way the stale row is never written back to the cache, so it cannot overwrite a newer live
/// entry — the session logs on disk are their own persistence.
fn stale_limits(cache_entry: Option<&Value>, mut log_limits: Vec<Value>) -> Vec<Value> {
    let seen = take_seen(&mut log_limits);
    cache_entry
        .filter(|c| c.get("fetched").and_then(Value::as_f64).is_some_and(|f| seen.is_none_or(|s| s <= f)))
        .and_then(|c| c.get("limits").and_then(Value::as_array).cloned())
        .unwrap_or(log_limits)
}

/// The same account's cache entry. When the row has a verifiable id (Codex's `account_id`, which a
/// malformed `id_token` can't blank), match on it; older entries without an `id` fall back to the
/// label — but an empty label proves nothing, so it matches nothing.
/// `id_expected` says the provider captures an identity (Codex), so a blank label is unverifiable
/// and must match nothing; providers with no identity mechanism have a legitimately blank label
/// and keep matching blank-label entries. Entries without an `id` (older cache) fall back to the
/// label whenever it is nonempty.
fn same_account(c: &Value, account: Option<&Value>, id: Option<&str>, id_expected: bool) -> bool {
    let label_ok = matches!(account, Some(a) if a.is_string() && !a.as_str().unwrap_or("").is_empty());
    match id.filter(|i| !i.is_empty()) {
        Some(id) => match c.get("id").and_then(Value::as_str) {
            Some(cid) => cid == id,
            None => label_ok && c.get("account") == account,
        },
        None => (label_ok || !id_expected) && c.get("account") == account,
    }
}

/// The verifiable cache identity each fetch captured from the login file it read, keyed by
/// "Provider:dir" (see `note_cache_id`). row() looks these up after the fetches instead of
/// re-reading the files, so a login swapped mid-run can't attach another account's id to this
/// row's numbers. Cache-only — never printed in the provider row.
static CACHE_IDS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn cache_ids() -> &'static Mutex<HashMap<String, String>> {
    CACHE_IDS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record the id a fetch captured from its own login-file snapshot (Codex's `account_id`, the id
/// the usage API is called with). The key is inserted even for a blank id: its presence marks the
/// provider as one that captures an identity, so a blank label is treated as unverifiable.
/// Cleared at the start of every report() run.
fn note_cache_id(name: &str, d: &str, id: String) {
    if let Ok(mut m) = cache_ids().lock() {
        m.insert(format!("{name}:{d}"), id);
    }
}

/// This run's captured identity for a row, plus whether the provider captures one at all.
fn row_cache_id(cache_key: &str) -> (Option<String>, bool) {
    match cache_ids().lock() {
        Ok(m) => (m.get(cache_key).cloned(), m.contains_key(cache_key)),
        Err(_) => (None, false),
    }
}

/// The fixed reset-window lengths (seconds) the pace marker needs, by provider and limit name.
/// Cache entries written before `window` was reported lack it, and the error path below shows
/// them verbatim — backfill the static ones there, so a cached row keeps its marker until the
/// next successful fetch rewrites the cache with the field.
fn known_window(provider: &str, limit: &str) -> Option<i64> {
    match (provider, limit) {
        ("Claude", "Session") => Some(5 * 3600),
        ("Claude", "Weekly" | "Weekly Opus" | "Weekly Sonnet") => Some(7 * 86400),
        ("Grok Build", "Weekly") => Some(7 * 86400),
        _ => None,
    }
}

/// One account's printed row plus its cache update, from its fetch and the start-of-run cache.
/// `None` = don't show the row at all (no login file). The update is `None` when the cache must be
/// left alone: error rows (they only read it) and stale rows (see stale_limits).
fn row(
    name: &'static str,
    d: &str,
    fetched: &Fetch,
    cache: &Map<String, Value>,
    now: f64,
) -> Option<(Value, Option<Value>)> {
    let cache_key = format!("{name}:{d}");
    let mut provider = Map::new();
    provider.insert("name".into(), name.into());
    match fetched {
        Ok((account, limits, tickets)) => {
            let stale = row_is_stale(name, tickets);
            let fallback_tickets = tickets.is_none();
            let (id, id_expected) = row_cache_id(&cache_key);
            let account_v = Value::String(account.clone());
            let mut limits = limits.clone();
            let live_error = take_live_error(&mut limits);
            let cached = cache
                .get(&cache_key)
                .filter(|c| same_account(c, Some(&account_v), id.as_deref(), id_expected));
            // Rollouts outlive login switches, even after the cache is cleared.
            if stale && cached.is_none() {
                let error = live_error.unwrap_or_else(|| "unexpected value in the reply".into());
                let mut failed = json!({"name": name, "account": account, "limits": [], "error": error});
                if let Some(id) = id.as_deref().filter(|i| !i.is_empty()) {
                    failed["who"] = json!(who_tag(id));
                }
                return Some((failed, None));
            }
            if stale && live_error.as_deref().is_some_and(|e| e.starts_with("HTTP Error") || e.contains(" changed its usage page (no ")) {
                provider.insert("answered".into(), json!(true));
            }
            // The Codex session-log fallback has no count: keep the last one rather than hide it.
            let tickets = match tickets {
                Some(t) => json!(t),
                None => cached.and_then(|c| c.get("tickets")).cloned().unwrap_or(json!(0)),
            };
            // The log fallback drops the live error. Keep a network-down mark from the log
            // limits even when stale_limits swaps in this account's cached bars.
            let net_down = stale && limits.iter().any(|l| l.get("offline").and_then(Value::as_bool) == Some(true));
            let mut limits = if stale { stale_limits(cached, limits.clone()) } else { limits.clone() };
            for l in limits.iter_mut().filter_map(Value::as_object_mut) {
                l.remove("offline"); // internal: never a bar field
            }
            clamp_used(&mut limits); // a numeric used outside 0..100 must not overflow the bar
            let no_plan = limits.is_empty();
            let entry = json!({"account": account, "limits": limits, "tickets": tickets});
            provider.extend(entry.as_object().cloned().unwrap_or_default());
            // A non-identifying tag for this login's cache id, so two organisations that share
            // an email stay separate in ticket totals and refill alerts. The raw id stays cache-only.
            if let Some(id) = id.as_deref().filter(|i| !i.is_empty()) {
                provider.insert("who".into(), json!(who_tag(id)));
            }
            if net_down {
                provider.insert("offline".into(), json!(true));
            }
            // No limits at all (e.g. the plan lapsed): say so instead of an empty card. Cache keeps [] so
            // an old bar never comes back as "last known numbers".
            if no_plan {
                let text = if name == "Grok Build" { GROK_NO_PERCENT } else { "no active plan" };
                provider.insert("error".into(), text.into());
            }
            // Session-log numbers are from the last CLI run, not this fetch: say so, so the widget can
            // leave the row out of its picks and refill checks (fresh rows stay eligible).
            if stale {
                provider.insert("stale".into(), json!(true));
                if let Some(at) = cached.and_then(|c| c.get("fetched")).filter(|v| v.is_number()) {
                    provider.insert("tickets_fetched".into(), at.clone());
                }
            } else {
                provider.insert("fetched".into(), json!(now));
            }
            let update = if stale {
                None
            } else {
                let mut update = entry.clone();
                if let Some(id) = id.as_deref().filter(|i| !i.is_empty()) {
                    // Verifiable identity, stored in the cache only — the provider row above never carries it.
                    update["id"] = json!(id);
                }
                if fallback_tickets {
                    // Let cache_merge keep the count another widget wrote since startup.
                    if let Some(o) = update.as_object_mut() {
                        o.remove("tickets");
                    }
                }
                // Marks the entry as a live fetch, which stale_limits looks for.
                update["fetched"] = json!(now);
                Some(update)
            };
            Some((Value::Object(provider), update))
        }
        Err(Err::NotFound) => None, // not installed / not an account dir: just don't show it
        Err(e) => {
            // Usage endpoints rate-limit (429); last good numbers still count down correctly.
            let (id, _) = row_cache_id(&cache_key);
            // Legacy entries have no id, and a failed fetch may have no identity to compare.
            let last = cache.get(&cache_key).and_then(Value::as_object).filter(|entry| {
                match (id.as_deref(), entry.get("id")) {
                    (Some(current), Some(stored)) if !current.is_empty() => stored == current,
                    (Some(current), None) if !current.is_empty() => false,
                    _ => true,
                }
            }).cloned();
            let cached = last.as_ref().and_then(|c| c.get("limits")?.as_array()).is_some_and(|l| !l.is_empty());
            if !cached && *e == Err::Other(CURSOR_MONTHLY.into()) {
                return None; // a Cursor user who never had Grok Build: no card
            }
            // If this run could not read the login, keep the cached identity's tag so refill
            // alerts still match the earlier reading. The raw id stays off the printed row.
            let cached_id = last.as_ref().and_then(|c| c.get("id")).and_then(Value::as_str).filter(|i| !i.is_empty()).map(str::to_string);
            provider.extend(last.unwrap_or_else(|| {
                json!({"account": "", "limits": []}).as_object().cloned().unwrap_or_default()
            }));
            // The cache-only identity must never reach the widget/tray output (error rows included).
            provider.remove("id");
            let who_id = id.as_deref().filter(|i| !i.is_empty()).or(cached_id.as_deref());
            if let Some(id) = who_id {
                provider.insert("who".into(), json!(who_tag(id)));
            }
            if let Some(ls) = provider.get_mut("limits").and_then(Value::as_array_mut) {
                clamp_used(ls);
                for l in ls.iter_mut() {
                    // an old cache can still carry `window` on OpenRouter's key cap (written before
                    // pay-as-you-go money lost it): drop it so the bar can't keep drawing a marker
                    if name == "OpenRouter" {
                        if let Some(o) = l.as_object_mut() {
                            o.remove("window");
                        }
                    }
                    // a cache entry from before these two were marked as one model's week (see claude_parse)
                    if name == "Claude" && matches!(str_of(l.get("name")).as_str(), "Weekly Opus" | "Weekly Sonnet") {
                        l["extra"] = json!(true);
                    }
                    // a cache entry from before `window` existed still gets the marker on its fixed windows
                    if l.get("window").is_none() {
                        if let Some(w) = known_window(name, &str_of(l.get("name"))) {
                            l["window"] = json!(w);
                        }
                    }
                }
            }
            // A recent read is as good as a live one: no error, unless it found no limits.
            if !(cached && *e == Err::Recent) {
                provider.insert("error".into(), why(name, e).into());
            }
            if let Err::Limited(until) | Err::Paused(until) = e {
                provider.insert("next_ask".into(), json!(until));
            }
            if matches!(e, Err::Paused(_) | Err::Recent) {
                provider.insert("reused".into(), json!(true));
            }
            Some((Value::Object(provider), None))
        }
    }
}

type Task = (&'static str, String, fn(&str) -> Fetch);

/// Fetch every account (minus `skip`), merge the cache, and return the JSON the widget draws.
/// `live`: ask Claude even when its last read is only a few minutes old (see claude_may_ask).
pub fn report(skip: &HashSet<String>, live: bool) -> Value {
    // This run's fetches repopulate the captured cache identities (note_cache_id).
    if let Ok(mut m) = cache_ids().lock() {
        m.clear();
    }
    let mut tasks: Vec<Task> = vec![];
    for (name, fetch, dirs) in PROVIDERS {
        if skip.contains(name) {
            continue; // unticked in the widget's Configure…: not even its login gets read
        }
        let mut accounts: Vec<String> = vec![];
        for d in dirs().iter().filter(|d| !d.is_empty()).map(|d| normpath(d)) {
            if !accounts.contains(&d) {
                accounts.push(d); // dedupe, keep order
            }
        }
        for d in accounts {
            tasks.push((name, d, fetch));
        }
    }
    json!({"providers": run(&tasks, &format!("{}/.cache/leftovers.json", home()), live)})
}

/// Fetch these accounts, all at once, merge the cache, and return their rows.
fn run(tasks: &[Task], cache_path: &str, live: bool) -> Vec<Value> {
    type Row = (&'static str, String, Fetch);
    // When this run asked, for `fetched`: a slow provider (or a PC that sleeps meanwhile) must not make the
    // others' reads look newer. Whole seconds: a fraction can come back from the cache slightly different.
    let at = now().floor();
    let mut cache = cache_read(cache_path);
    migrate_cache(&mut cache);
    let mut result = vec![];
    let mut updates = Map::new();
    // Fetches only read their own login files and hit the network/run a CLI; nothing mutable is
    // shared (the statics are OnceLocks of Sync values), so they can all run at once.
    let fetched: Vec<Row> = std::thread::scope(|s| {
        // If the OS refuses a thread, run that fetch here instead of dropping its row.
        let handles: Vec<_> = tasks.iter().map(|(name, d, fetch)| {
            let job = || {
                let ask = if *name == "Claude" { claude_may_ask(d, &cache, live) } else { Ok(()) };
                (*name, d.clone(), ask.and_then(|()| fetch(d)))
            };
            std::thread::Builder::new().spawn_scoped(s, job).map_err(|_| job())
        }).collect();
        handles.into_iter().zip(tasks).map(|(h, (name, d, _))| h.map_or_else(|row| row, |h| joined(name, d, h.join()))).collect()
    });
    for (name, d, fetched) in fetched {
        let cache_key = format!("{name}:{d}");
        if let Err(Err::Limited(until)) = fetched {
            // Under the account: two folders with one login share it. A login that names no account gets none.
            if let Some(id) = row_cache_id(&cache_key).0.filter(|id| !id.is_empty()) {
                updates.insert(format!("pause:Claude:{id}"), json!({"until": until}));
            }
        }
        if let Some((mut provider, update)) = row(name, &d, &fetched, &cache, at) {
            if let Some(limits) = provider.get_mut("limits") {
                refill_passed(limits, now());
            }
            if let Some(update) = update {
                updates.insert(cache_key.clone(), update.clone());
                cache.insert(cache_key, update);
            }
            result.push(provider);
        }
    }
    cache_merge(cache_path, &updates);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use std::sync::Arc;

    fn t(s: &str) -> f64 {
        ts_str(s).unwrap()
    }
    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> f64 {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap().timestamp() as f64
    }
    fn tmp(tag: &str) -> PathBuf {
        let p = env::temp_dir().join(format!("leftovers-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir(&p).unwrap(); // not create_dir_all: that accepts a folder another user put there
        p
    }

    // ---- ports of selfcheck() ----

    #[test]
    fn antigravity() {
        let models = json!({
            "gemini-3-flash": {"displayName": "Gemini 3 Flash", "quotaInfo": {"resetTime": "2026-11-09T22:29:34Z"}},
            "gemini-2.5-pro": {"displayName": "Gemini 2.5 Pro", "quotaInfo": {"remainingFraction": 0.5}},
            "claude-opus-4-6-thinking": {"displayName": "Claude Opus", "quotaInfo": {"remainingFraction": 0.75}},
            "tab_flash_lite_preview": {"quotaInfo": {"remainingFraction": 0}}
        });
        // gemini-3-flash has no remainingFraction: it is skipped, not read as 100% used
        assert_eq!(
            antigravity_limits(&models, 0.0).unwrap(),
            vec![
                json!({"name": "Gemini", "used": 50.0, "resets": null}),
                json!({"name": "Claude & GPT", "used": 25.0, "resets": null}),
            ]
        );
    }

    #[test]
    fn antigravity_limits_missing_fraction_is_not_100() {
        // regression: a quotaInfo with a resetTime but no remainingFraction produced a Gemini bar at
        // used 100; now that model is skipped and only the Claude bar remains
        let models = json!({
            "gemini-3-flash": {"displayName": "Gemini 3 Flash", "quotaInfo": {"resetTime": "2026-12-09T19:57:51Z"}},
            "claude-opus-4-6": {"displayName": "Claude Opus", "quotaInfo": {"remainingFraction": 0.5}}
        });
        assert_eq!(
            antigravity_limits(&models, 0.0).unwrap(),
            vec![json!({"name": "Claude & GPT", "used": 50.0, "resets": null})]
        );
        // a missing fraction (or JSON null) is unknown, not "nothing left"
        assert_eq!(antigravity_used(None).unwrap(), None);
        assert_eq!(antigravity_used(Some(&json!(null))).unwrap(), None);
    }

    #[test]
    fn antigravity_used_extreme_fractions() {
        // fractions outside 0..1 must saturate instead of overflowing i64 (Python's ints can't)
        assert_eq!(antigravity_used(Some(&json!(0))).unwrap().unwrap(), (100.0, json!(100)));
        assert_eq!(antigravity_used(Some(&json!(1))).unwrap().unwrap(), (0.0, json!(0)));
        assert_eq!(antigravity_used(Some(&json!(9223372036854775807i64))).unwrap().unwrap().1, json!(-9223372036854775808i64));
        assert_eq!(antigravity_used(Some(&json!(-9223372036854775808i64))).unwrap().unwrap().1, json!(9223372036854775807i64));
        assert_eq!(antigravity_used(Some(&json!(18446744073709551615u64))).unwrap().unwrap().1, json!(-9223372036854775808i64));
    }

    #[test]
    fn antigravity_summary_quotas() {
        let summary = json!({"groups": [{"displayName": "Claude and GPT models", "buckets": [
            {"bucketId": "3p-weekly", "window": "weekly", "resetTime": "2026-12-03T12:48:24Z", "remainingFraction": 0},
            {"bucketId": "3p-5h", "window": "5h", "resetTime": "2026-11-26T17:48:24Z", "disabled": true, "remainingFraction": 0}
        ]}]});
        assert_eq!(antigravity_summary(&summary).unwrap(), vec![json!({
            "name": "Claude & GPT", "used": 100, "resets": t("2026-12-03T12:48:24Z"), "window": 604800
        })]);

        let five_hour = json!({"groups": [{"displayName": "Claude and GPT models", "buckets": [
            {"window": "5h", "resetTime": "2026-11-26T17:48:24Z", "remainingFraction": 0.25}
        ]}]});
        assert_eq!(antigravity_summary(&five_hour).unwrap(), vec![json!({
            "name": "Claude & GPT 5h", "used": 75.0, "resets": t("2026-11-26T17:48:24Z")
        })]); // a non-weekly window's length isn't guessed
    }

    #[test]
    fn antigravity_summary_overrides_model_group() {
        let models = json!({
            "gemini-3-flash": {"displayName": "Gemini", "quotaInfo": {"remainingFraction": 0.8}},
            "claude-opus": {"displayName": "Claude", "quotaInfo": {"remainingFraction": 1.0}}
        });
        let summary = json!({"groups": [{"displayName": "Claude and GPT models", "buckets": [
            {"window": "weekly", "remainingFraction": 0}
        ]}]});
        assert_eq!(antigravity_merge(antigravity_limits(&models, 0.0).unwrap(), antigravity_summary(&summary).unwrap()), vec![
            json!({"name": "Gemini", "used": 20.0, "resets": null}),
            json!({"name": "Claude & GPT", "used": 100, "resets": null, "window": 604800})
        ]);
    }

    #[test]
    fn resets() {
        let now = utc(2026, 11, 6, 18, 30); // a Friday
        assert_eq!(next_reset(Some("day"), now), Some(utc(2026, 11, 7, 0, 0)));
        assert_eq!(next_reset(Some("week"), now), Some(utc(2026, 11, 9, 0, 0)));
        assert_eq!(next_reset(Some("month"), utc(2026, 12, 31, 0, 0)), Some(utc(2027, 1, 1, 0, 0)));
        assert_eq!(next_reset(None, now), None);
        assert_eq!(next_reset(Some("week"), utc(2026, 11, 9, 5, 0)), Some(utc(2026, 11, 16, 0, 0))); // a Monday
    }

    #[test]
    fn resets_at_max_date() {
        // the week branch must give up (null resets) instead of adding days past NaiveDate::MAX
        let max = NaiveDate::MAX.and_hms_opt(0, 0, 0).unwrap().and_utc().timestamp() as f64;
        assert_eq!(next_reset(Some("week"), max), None);
        assert_eq!(next_reset(Some("day"), max), None);
        assert_eq!(next_reset(Some("month"), max), None);
    }

    #[test]
    fn window_lengths() {
        // month_window: the calendar month containing `now`, from its 1st 00:00 UTC to the reset
        assert_eq!(month_window(utc(2026, 12, 1, 0, 0), utc(2026, 11, 15, 12, 0)), Some(30 * 86400));
        assert_eq!(month_window(utc(2027, 1, 1, 0, 0), utc(2026, 12, 31, 23, 59)), Some(31 * 86400)); // across the year boundary
        // a reset that isn't the 1st still measures from the 1st of the month
        assert_eq!(month_window(utc(2026, 12, 31, 23, 0), utc(2026, 12, 1, 0, 0)), Some(30 * 86400 + 23 * 3600));
        // a fractional reset (millis in the ISO string) truncates to whole seconds
        assert_eq!(month_window(t("2026-12-01T00:00:00.500Z"), utc(2026, 11, 15, 12, 0)), Some(30 * 86400));
        // a `now` past DateTime's range gives up (None) instead of panicking
        assert_eq!(month_window(1.0, i64::MAX as f64), None);

        // bars whose window length isn't known carry no `window` key at all (the widget draws no marker)
        let no_window = |limits: Vec<Value>, what: &str| assert!(limits.iter().all(|l| l.get("window").is_none()), "{what}");
        no_window(
            opencode_limits(&json!({"usage": {"rolling": {"percent": 1, "resetsAt": 1}, "weekly": {"percent": 2, "resetsAt": 2}, "monthly": {"percent": 3, "resetsAt": 3}}})).unwrap(),
            "opencode",
        );
        no_window(fx_limits("[credits] balance=1\n[credits] used=1\n").unwrap(), "fx");
        no_window(
            nous_limits(&json!({"usage_window": {"gauges": [{"id": "d", "used_bp": 100, "resets_at_ms": 1798761600000i64}]}, "subscription": {}})).unwrap(),
            "nous gauges",
        );
        // Grok's monthly "Credits" period: only the weekly one is 7d
        let mut monthly = json!({"creditUsagePercent": 10, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_MONTHLY", "end": "2026-12-01T00:00:00Z"}});
        no_window(grok_limits(&monthly).unwrap(), "grok monthly");
        monthly["currentPeriod"]["type"] = json!("USAGE_PERIOD_TYPE_WEEKLY");
        assert_eq!(grok_limits(&monthly).unwrap()[0]["window"], json!(604800));
        // OpenRouter's key budget is a spend cap on prepaid credits (pay-as-you-go), not a plan
        // allowance: no key limit (daily/weekly/monthly) gets a window, so no pace marker
        let credits = json!({"total_credits": 20, "total_usage": 4.9});
        for p in ["daily", "weekly", "monthly"] {
            let info = json!({"limit": 20, "limit_reset": p, "limit_remaining": 18.5});
            no_window(openrouter_limits(&credits, &info, utc(2026, 11, 6, 18, 30)).unwrap(), &format!("openrouter {p}"));
        }
        // Kiro's plan credits reset at 00:00 UTC on the 1st: a calendar-month window, like Mistral's
        let kiro_now = utc(2026, 12, 9, 12, 0);
        let kiro = kiro_limits(
            &json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "usageLimit": 2, "nextDateReset": 1798761600.0}]}),
            kiro_now,
        )
        .unwrap();
        assert_eq!(kiro[0]["window"], json!((utc(2027, 1, 1, 0, 0) - utc(2026, 12, 1, 0, 0)) as i64)); // Dec 1st to Jan 1st
        // a reset that isn't a month boundary still measures from the 1st, like Mistral's
        assert_eq!(
            kiro_limits(&json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "usageLimit": 2, "nextDateReset": utc(2026, 12, 20, 0, 0)}]}), kiro_now).unwrap()[0]["window"],
            json!((utc(2026, 12, 20, 0, 0) - utc(2026, 12, 1, 0, 0)) as i64)
        );
        // no nextDateReset (e.g. the trial bar): no window
        assert!(kiro_limits(&json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "usageLimit": 2}]}), kiro_now).unwrap()[0].get("window").is_none());
        // Claude's extra `limits`-list windows: only the fixed Session/Weekly keys have a length
        let (limits, _) = claude_parse(
            &json!({"limits": [{"kind": "weekly_scoped", "group": "weekly", "percent": 5, "scope": {"model": {"display_name": "Fable"}}}]}),
            utc(2026, 11, 10, 0, 0),
        )
        .unwrap();
        no_window(limits, "claude extras");
        // Antigravity's model-level bars (fetchAvailableModels) have a rolling reset, not a fixed window
        let models = json!({"gemini-3-flash": {"displayName": "Gemini", "quotaInfo": {"remainingFraction": 0.5, "resetTime": "2026-12-09T19:57:51Z"}}});
        no_window(antigravity_limits(&models, 0.0).unwrap(), "antigravity models");
    }

    #[test]
    fn money_label_openrouter() {
        let credits = json!({"total_credits": 20, "total_usage": 4.9});
        for (remaining, expected) in [(0.0, "$20.00/$20"), (21.5, "$0.00/$20"), (-5.0, "$20.00/$20")] {
            let info = json!({"limit": 20, "limit_remaining": remaining, "limit_reset": "weekly"});
            assert_eq!(openrouter_limits(&credits, &info, 0.0).unwrap()[1]["value"], expected);
        }
    }

    #[test]
    fn money_label_kiro() {
        let data = json!({"usageBreakdownList": [{"currentUsage": 25, "usageLimit": 20,
            "freeTrialInfo": {"freeTrialStatus": "ACTIVE", "currentUsage": -1, "usageLimit": 5}}]});
        let bars = kiro_limits(&data, 0.0).unwrap();
        assert_eq!(bars[0]["value"], "20/20");
        assert_eq!(bars[1]["value"], "0/5");
    }

    #[test]
    fn money_label_fx() {
        let bars = fx_limits("[credits] balance=-0.5\n[credits] used=2\n").unwrap();
        assert_eq!(bars[0]["value"], "$0.00 left");
    }

    #[test]
    fn openrouter() {
        let now = utc(2026, 11, 6, 18, 30);
        let credits = json!({"total_credits": 20, "total_usage": 4.9});
        let mut info = json!({"limit": 20, "limit_reset": "monthly", "limit_remaining": 18.5, "usage": 4.9, "usage_monthly": 1.5});
        assert_eq!(
            openrouter_limits(&credits, &info, now).unwrap(),
            vec![
                json!({"name": "Credits", "used": 24.5, "resets": null, "value": "$15.10 left"}),
                json!({"name": "Key this month", "used": 7.5, "resets": next_reset(Some("month"), now), "value": "$1.50/$20"}), // no window: prepaid credits, not a plan allowance
            ]
        );
        info["include_byok_in_limit"] = json!(true);
        info["byok_usage_monthly"] = json!(1);
        info["limit_remaining"] = json!(17.5);
        assert_eq!(openrouter_limits(&credits, &info, now).unwrap()[1]["value"], "$2.50/$20");
        assert_eq!(
            openrouter_limits(&json!({"total_credits": 0, "total_usage": 0}), &json!({"limit": null, "usage": 0}), now).unwrap(),
            // a never-funded key (free models only) is `extra`: it must not pin the panel at 0%
            vec![json!({"name": "Credits", "used": 100, "resets": null, "value": "$0.00 left", "extra": true})]
        );
        // credits that were bought and spent are a real limit: no `extra`
        let spent = openrouter_limits(&json!({"total_credits": 10, "total_usage": 10}), &json!({"limit": null}), now).unwrap();
        assert_eq!(spent[0].get("extra"), None);
        // a limit with no limit_remaining is a changed API, not a crash
        assert_eq!(
            openrouter_limits(&credits, &json!({"limit": 5}), now),
            Err(Err::Missing("limit_remaining".into()))
        );
    }

    #[test]
    fn grok() {
        let lapsed = json!({"currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2026-11-14T18:59:33.334+00:00"},
                            "prepaidBalance": {"val": 0}}); // real shape after the plan ended, 2026-11-08
        assert_eq!(grok_limits(&lapsed).unwrap(), Vec::<Value>::new());
        let mut live = lapsed.clone();
        live["creditUsagePercent"] = json!(40.0);
        assert_eq!(
            grok_limits(&live).unwrap(),
            vec![json!({"name": "Weekly", "used": 40.0, "resets": t("2026-11-14T18:59:33.334+00:00"), "window": 604800})]
        );
        live["currentPeriod"]["type"] = json!("USAGE_PERIOD_TYPE_MONTHLY");
        assert_eq!(grok_limits(&live).unwrap()[0]["name"], "Credits");
    }

    #[test]
    fn cursor_dashboard_usage() {
        // GetCurrentPeriodUsage's reply for a Grok Build week (Dec 5 18:59:33 UTC -> Dec 12, epoch ms):
        // one Weekly bar with the cycle end as reset and the cycle length as window (pace marker)
        let data = json!({
            "billingCycleStart": 1796497173000i64,
            "billingCycleEnd": 1797101973000i64,
            "planUsage": {"totalPercentUsed": 42.0, "autoPercentUsed": 41.5, "apiPercentUsed": 0.5}
        });
        assert_eq!(
            cursor_limits(&data).unwrap(),
            vec![json!({"name": "Weekly", "used": 42.0, "resets": 1797101973.0, "window": 604800})]
        );
        // total missing: the auto percent is the fallback; apiPercentUsed (pay-as-you-go) is never this bar
        let auto = json!({"billingCycleStart": 1796497173000i64, "billingCycleEnd": 1797101973000i64, "planUsage": {"autoPercentUsed": 17.25}});
        assert_eq!(cursor_limits(&auto).unwrap()[0]["used"], json!(17.25));
        // a month-long cycle names the bar Monthly, still with the cycle as its window
        let month = json!({"billingCycleStart": 1796083200000i64, "billingCycleEnd": 1798761600000i64, "planUsage": {"totalPercentUsed": 8}});
        let l = &cursor_limits(&month).unwrap()[0];
        assert_eq!(l["name"], json!("Monthly"));
        assert_eq!(l["window"], json!(2678400));
        assert_eq!(l["resets"], json!(1798761600.0));
        // ...and a month-long cycle is Cursor's own plan, so grok() doesn't take it as Grok Build's week
        assert!(!is_grok_week(&cursor_limits(&month).unwrap()));
        assert!(is_grok_week(&cursor_limits(&data).unwrap()));
        // no cycle bounds: the used percent stays, but no reset and no window (no marker)
        let bare = json!({"planUsage": {"totalPercentUsed": 3}});
        assert_eq!(cursor_limits(&bare).unwrap(), vec![json!({"name": "Weekly", "used": 3.0, "resets": null})]);
        // ...but without the bounds nothing proves it is a week, so grok() doesn't take it either
        assert!(!is_grok_week(&cursor_limits(&bare).unwrap()));
        // ISO strings work too (reset_secs reads them)
        let iso = json!({"billingCycleStart": "2026-12-05T18:59:33Z", "billingCycleEnd": "2026-12-12T18:59:33Z", "planUsage": {"totalPercentUsed": 1}});
        assert_eq!(cursor_limits(&iso).unwrap()[0]["window"], json!(604800));
        // no planUsage (or no percent in it) is a changed page, not "no active plan": the cache is kept
        assert_eq!(cursor_limits(&json!({})), Err(Err::Missing("planUsage".into())));
        assert_eq!(cursor_limits(&json!({"planUsage": {}})), Err(Err::Missing("planUsage percent".into())));
    }

    #[test]
    fn errors_and_args() {
        assert_eq!(
            why("Grok Build", &Err::Missing("creditUsagePercent".into())),
            "Grok Build changed its usage page (no creditUsagePercent)"
        );
        assert_eq!(why("Grok Build", &Err::Missing(String::new())), "Grok Build changed its usage page (no )");
        // an Err::Other that isn't a known-safe message is cleaned, not passed through
        assert_eq!(why("Codex", &Err::Other("login expired".into())), "unexpected value in the reply");
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let set = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        assert_eq!(skipped(&a(&["limits.py", "--skip", "Grok,Codex"])), set(&["Grok Build", "Codex"]));
        assert_eq!(skipped(&a(&["limits.py", "--skip", "Grok Build,Codex"])), set(&["Grok Build", "Codex"]));
        assert_eq!(skipped(&a(&["limits.py"])), set(&[]));
        assert_eq!(skipped(&a(&["limits.py", "--skip", ""])), set(&[]));
        assert_eq!(skipped(&a(&["limits.py", "--skip"])), set(&[]));
    }

    #[test]
    fn codex_api_key_login_is_hidden() {
        let d = tmp("apikey");
        let p = d.to_str().unwrap();
        fs::write(d.join("auth.json"), r#"{"OPENAI_API_KEY": "sk-test", "tokens": null}"#).unwrap();
        assert_eq!(codex(p), Err(Err::NotFound));
        fs::write(d.join("auth.json"), r#"{"OPENAI_API_KEY": "sk-test"}"#).unwrap();
        assert_eq!(codex(p), Err(Err::NotFound));
        fs::remove_file(d.join("auth.json")).unwrap();
        assert_eq!(codex(p), Err(Err::NotFound)); // no login file at all
        let _ = fs::remove_dir_all(&d);
    }

    // ---- synthetic fixtures ----

    #[test]
    fn claude_usage() {
        let now = utc(2026, 11, 8, 12, 0);
        let data = json!({
            "five_hour": {"utilization": 12.0, "resets_at": "2026-11-08T17:00:00+00:00"},
            "seven_day": {"utilization": 40, "resets_at": null},
            "seven_day_opus": null,
            "cedar_ember": {"eligible": true, "grants": [
                {"usable_now": true, "paused": false, "resets_left": 2, "ends_at": "2026-12-01T00:00:00Z"},
                {"usable_now": true, "paused": true, "resets_left": 5, "ends_at": "2026-12-01T00:00:00Z"},
                {"usable_now": true, "paused": false, "resets_left": 7, "ends_at": "2026-01-01T00:00:00Z"},
                {"usable_now": false, "paused": false, "resets_left": 9, "ends_at": "2026-12-01T00:00:00Z"},
                {"usable_now": true, "resets_left": 1}
            ]}
        });
        let (limits, tickets) = claude_parse(&data, now).unwrap();
        assert_eq!(tickets, 3); // active + no end date; paused, expired and not-usable ones don't count
        assert_eq!(
            limits,
            vec![
                json!({"name": "Session", "used": 12.0, "resets": t("2026-11-08T17:00:00+00:00"), "window": 18000}),
                json!({"name": "Weekly", "used": 40, "resets": null, "window": 604800}),
            ]
        );
        let mut off = data.clone();
        off["cedar_ember"]["eligible"] = json!(false);
        assert_eq!(claude_parse(&off, now).unwrap().1, 0);
        // no cedar_ember at all, and the other weekly limits present
        let (limits, tickets) = claude_parse(
            &json!({"seven_day_opus": {"utilization": 1, "resets_at": null}, "seven_day_sonnet": {"utilization": 2}}),
            now,
        )
        .unwrap();
        assert_eq!((limits.len(), tickets), (2, 0));
        assert_eq!(limits[0]["name"], "Weekly Opus");
        assert_eq!(limits[1]["name"], "Weekly Sonnet");
        // a limit without "utilization" is a changed API
        assert_eq!(claude_parse(&json!({"five_hour": {"resets_at": null}}), now), Err(Err::Missing("utilization".into())));
    }

    #[test]
    fn claude_tickets_expired_epoch_ends_at_and_negative_resets_left() {
        // an ends_at that parses to epoch 0 (1970) is expired, not "no end date"; a negative
        // resets_left is clamped to 0 (T3 Code's Grant schema requires Int >= 0), so it can't
        // subtract from the count
        let now = utc(2026, 11, 10, 0, 0);
        let data = json!({"cedar_ember": {"eligible": true, "grants": [
            {"usable_now": true, "resets_left": 2, "ends_at": "1970-01-01T00:00:00Z"},
            {"usable_now": true, "resets_left": -5},
            {"usable_now": true, "resets_left": 3}
        ]}});
        assert_eq!(claude_parse(&data, now).unwrap().1, 3);
    }

    #[test]
    fn claude_tickets_extreme_resets_left() {
        // grants at the i64 bounds must saturate the ticket count, not overflow it
        let now = utc(2026, 11, 10, 0, 0);
        let data = json!({"cedar_ember": {"eligible": true, "grants": [
            {"usable_now": true, "paused": false, "resets_left": 9223372036854775807i64, "ends_at": "2026-12-01T00:00:00Z"},
            {"usable_now": true, "paused": false, "resets_left": 9223372036854775807i64, "ends_at": "2026-12-01T00:00:00Z"}
        ]}});
        assert_eq!(claude_parse(&data, now).unwrap().1, 9223372036854775807i64);
    }

    #[test]
    fn claude_promo_buckets() {
        let now = utc(2026, 11, 10, 0, 0);
        let base = json!({
            "five_hour": {"utilization": 70.0, "resets_at": "2026-11-10T00:40:00+00:00"},
            "seven_day": {"utilization": 52.0, "resets_at": "2026-11-14T19:00:00+00:00"},
            "seven_day_opus": {"utilization": 5.0, "resets_at": null},
        });
        // no `limits` list (or an empty one): only the fixed windows
        let (plain, _) = claude_parse(&base, now).unwrap();
        assert_eq!(plain.len(), 3);
        let mut empty = base.clone();
        empty["limits"] = json!([]);
        assert_eq!(claude_parse(&empty, now).unwrap().0, plain);

        // shaped like the real response during the Fable launch (2026-11-10), plus made-up future entries
        let mut promo = base.clone();
        promo["limits"] = json!([
            {"kind": "session", "group": "session", "percent": 70, "resets_at": "2026-11-10T00:40:00+00:00", "scope": null},
            {"kind": "weekly_all", "group": "weekly", "percent": 52, "resets_at": "2026-11-14T19:00:00+00:00", "scope": null},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 19, "resets_at": "2026-11-14T18:59:59.653870+00:00",
             "scope": {"model": {"display_name": "Fable"}, "surface": null}, "is_active": false, "new_field": [1]},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 5, "scope": {"model": {"display_name": "Opus"}}},
            {"kind": "launch_bonus", "percent": 3.5, "resets_at": "not a date"},
            {"kind": "weekly_scoped", "group": "weekly", "scope": {"model": {"display_name": "NoPercent"}}},
            {"percent": 1},
            "junk"
        ]);
        let (limits, _) = claude_parse(&promo, now).unwrap();
        assert_eq!(limits[..3], plain[..]); // Weekly Opus not doubled
        assert_eq!(
            limits[3..],
            [
                json!({"name": "Weekly Fable", "used": 19, "resets": t("2026-11-14T18:59:59.653870+00:00"), "extra": true}),
                json!({"name": "Launch bonus", "used": 3.5, "resets": null, "extra": true}),
            ]
        );
    }

    #[test]
    fn codex_go_plan() {
        let data = json!({
            "rate_limit": {
                "primary_window": {"limit_window_seconds": 2592000, "used_percent": 12.5, "reset_at": 1794000000},
                "secondary_window": null
            },
            "rate_limit_reset_credits": {"available_count": 2}
        });
        assert_eq!(
            codex_wham(&data).unwrap(),
            (vec![json!({"name": "Monthly", "used": 12.5, "resets": 1794000000.0, "window": 2592000})], 2)
        );
        // Plus-style: 5 h and 7 d windows, no credits block
        let data = json!({"rate_limit": {
            "primary_window": {"limit_window_seconds": 18000, "used_percent": 3, "reset_at": 10},
            "secondary_window": {"limit_window_seconds": 604800, "used_percent": 4},
        }});
        let (limits, tickets) = codex_wham(&data).unwrap();
        assert_eq!(tickets, 0);
        assert_eq!(limits[0], json!({"name": "Session", "used": 3, "resets": 10.0, "window": 18000}));
        assert_eq!(limits[1], json!({"name": "Weekly", "used": 4, "resets": null, "window": 604800}));
        assert_eq!(codex_wham(&json!({})), Err(Err::Missing("rate_limit".into())));
        assert_eq!(window_name(120), "2h");
    }

    #[test]
    fn codex_session_log() {
        let d = tmp("log");
        let day = d.join("sessions/2026/11/08");
        fs::create_dir_all(&day).unwrap();
        let line = |used: f64| {
            format!(r#"{{"payload":{{"rate_limits":{{"primary":{{"window_minutes":43200,"used_percent":{used},"resets_at":1794000000}},"secondary":null}}}}}}"#)
        };
        // Oldest first: unrelated data, null windows, then a malformed usage line and a half-written last line.
        let content = format!(
            "{}\n{{\"payload\":{{\"type\":\"other\"}}}}\n{}\n{}\n{{\"payload\":{{\"rate_limits\":{{\"primary\":{{\"window_minutes\":300}}}}}}}}\n{{\"payload\":{{\"rate_limits\":{{\"prim",
            line(10.0),
            line(20.0),
            r#"{"payload":{"rate_limits":{"primary":null,"secondary":null}}}"#
        );
        fs::write(day.join("rollout-a.jsonl"), content).unwrap();
        fs::write(day.join("notes.txt"), "ignored").unwrap();
        let got = codex_logs(d.to_str().unwrap()).unwrap().unwrap();
        assert_eq!(got, vec![json!({"name": "Monthly", "used": 20, "resets": 1794000000.0, "window": 2592000})]);
        // a window with no numeric used_percent is skipped, not turned into a bar
        assert_eq!(codex_log_line(r#"{"payload":{"rate_limits":{"primary":{"window_minutes":300}}}}"#), Ok(None));
        assert_eq!(
            codex_log_line(r#"{"payload":{"rate_limits":{"primary":{"window_minutes":300,"used_percent":null}}}}"#),
            Ok(None)
        );
        // one bad window skips the whole line, so the scan reaches an older line with both bars
        assert_eq!(
            codex_log_line(r#"{"payload":{"rate_limits":{"primary":{"window_minutes":300,"used_percent":10,"resets_at":1},"secondary":{"window_minutes":10080,"used_percent":null}}}}"#),
            Ok(None)
        );
        assert_eq!(codex_log_line("not json with \"rate_limits\""), Ok(None));
        assert_eq!(codex_logs("/nonexistent-leftovers-test").unwrap(), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn codex_log_line_window_overflow() {
        // a corrupt window_minutes must not overflow (wrap in a release build) into a bogus window:
        // the line is skipped like any malformed one, so the scan reaches an older line
        let huge = r#"{"payload":{"rate_limits":{"primary":{"window_minutes":9223372036854775807,"used_percent":10,"resets_at":1}}}}"#;
        assert_eq!(codex_log_line(huge), Ok(None));
        let min = r#"{"payload":{"rate_limits":{"primary":{"window_minutes":-9223372036854775808,"used_percent":10}}}}"#;
        assert_eq!(codex_log_line(min), Ok(None));
        // a sane window still parses, with window = minutes x 60
        let ok = r#"{"payload":{"rate_limits":{"primary":{"window_minutes":300,"used_percent":10,"resets_at":1}}}}"#;
        assert_eq!(
            codex_log_line(ok).unwrap().unwrap(),
            vec![json!({"name": "Session", "used": 10, "resets": 1.0, "window": 18000})]
        );
    }

    #[test]
    fn codex_log_line_normalizes_resets_at() {
        // the live wham path normalizes reset_at through reset_secs; the session-log path must
        // too, or a millisecond / quoted / ISO resets_at draws a countdown thousands of years
        // out (or none at all) and refill_passed never sees the reset as passed
        let resets = |at: Value| {
            let line = json!({
                "payload": {"rate_limits": {"primary": {"window_minutes": 300, "used_percent": 10, "resets_at": at}}}
            })
            .to_string();
            codex_log_line(&line).unwrap().unwrap()[0]["resets"].clone()
        };
        assert_eq!(resets(json!(1794000000)), json!(1794000000.0)); // epoch seconds pass through
        assert_eq!(resets(json!(1794000000000i64)), json!(1794000000.0)); // epoch milliseconds
        assert_eq!(resets(json!("1794000000000")), json!(1794000000.0)); // quoted milliseconds
        assert_eq!(resets(json!("1794000000")), json!(1794000000.0)); // quoted seconds
        assert_eq!(resets(json!("2026-12-10T00:00:00Z")), json!(1796860800.0)); // ISO
        assert_eq!(resets(json!(null)), Value::Null); // missing/null: no reset, like the live path
        assert_eq!(resets(json!("soon")), Value::Null); // garbage: no reset, never a bogus one
        assert_eq!(resets(json!(true)), Value::Null);
    }

    #[test]
    fn helpers() {
        assert_eq!(normpath("/a//b/../c/"), "/a/c");
        assert_eq!(normpath("/home/u/.claude-2/"), "/home/u/.claude-2");
        assert_eq!(normpath("openrouter"), "openrouter");
        assert_eq!(normpath("//x"), "//x");
        assert_eq!(normpath("///x/./y"), "/x/y");
        assert_eq!(normpath("a/../.."), "..");
        assert_eq!(normpath("/.."), "/");
        assert_eq!(normpath("./"), ".");
        assert_eq!(fmt_g(20.0), "20");
        assert_eq!(fmt_g(20.5), "20.5");
        assert_eq!(fmt_g(1e6), "1e+06");
        assert_eq!(fmt_g(0.0001), "0.0001");
        assert_eq!(fmt_g(0.00001), "1e-05");
        assert_eq!(fmt_g(123456.7), "123457");
        assert_eq!(round1(0.25), 0.2);
        assert_eq!(round1(24.500000000000004), 24.5);
        assert_eq!(t("2026-11-14T18:59:33.334+00:00"), t("2026-11-14T20:59:33.334+02:00"));
        assert_eq!(t("2026-11-09T00:00:00Z"), utc(2026, 11, 9, 0, 0));
        assert_eq!(ts(Some(&json!(""))).unwrap(), None);
        assert!(ts_str("nope").is_err());
        assert_eq!(quote_plus("a b&c~"), "a+b%26c~");
        assert_eq!(jwt("x.eyJlbWFpbCI6InVzZXJAZXhhbXBsZS5jb20ifQ.y").unwrap()["email"], "user@example.com");
        assert_eq!(jwt("nodots"), Err(Err::Other("list index out of range".into())));
        assert!(fresh(1.0, "claude").is_err());
        assert_eq!(fresh(1.0, "claude"), Err(Err::Other("updates after next claude use".into())));
        assert!(fresh(now() + 100.0, "claude").is_ok());
        assert_eq!(
            Err::from(io::Error::from(io::ErrorKind::NotFound)),
            Err::NotFound
        );
    }

    // ---- shapes seen or plausible in the wild, none covered before ----

    #[test]
    fn t3_instances_shapes() {
        let settings = json!({
            "providerInstances": {
                "ok": {"driver": "codex", "config": {"homePath": "~/codex-a", "shadowHomePath": "~/codex-b"}},
                "noConfig": {"driver": "codex"}, // AGENTS.md: some instances have no config key at all
                "nullConfig": {"driver": "codex", "config": null},
                "wrongType": {"driver": "codex", "config": {"homePath": 5}},
                "emptyPath": {"driver": "codex", "config": {"homePath": ""}},
                "otherDriver": {"driver": "claudeAgent", "config": {"homePath": "~/claude"}},
                "noDriver": {"config": {"homePath": "~/x"}},
                "broken": "not an object"
            },
            "instancesArray": []
        });
        let h = home();
        assert_eq!(
            t3_instances(&settings, "codex", &["homePath", "shadowHomePath"]),
            vec![format!("{h}/codex-a"), format!("{h}/codex-b")]
        );
        assert_eq!(t3_instances(&settings, "claudeAgent", &["homePath"]), vec![format!("{h}/claude")]);
        assert_eq!(t3_instances(&json!({}), "codex", &["homePath"]), Vec::<String>::new());
        assert_eq!(t3_instances(&json!({"providerInstances": []}), "codex", &["homePath"]), Vec::<String>::new());
    }

    #[test]
    fn claude_promo_scope_variants() {
        let now = utc(2026, 11, 10, 0, 0);
        let data = json!({"limits": [
            {"kind": "weekly_scoped", "group": "weekly", "percent": 19, "scope": {"surface": {"display_name": "Chat"}}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 8,
             "scope": {"model": {"display_name": "Fable"}, "surface": {"display_name": "Chat"}}}
        ]});
        let (limits, _) = claude_parse(&data, now).unwrap();
        assert_eq!(
            limits,
            vec![
                json!({"name": "Weekly Chat", "used": 19, "resets": null, "extra": true}),
                json!({"name": "Weekly Fable Chat", "used": 8, "resets": null, "extra": true}),
            ]
        );
    }

    #[test]
    fn codex_wham_normalizes_reset_at() {
        let reset = |at: Value| {
            let data = json!({"rate_limit": {"primary_window": {
                "limit_window_seconds": 18000, "used_percent": 12.5, "reset_at": at
            }}});
            codex_wham(&data).unwrap().0[0]["resets"].clone()
        };
        assert_eq!(
            [reset(json!(1794000000000i64)), reset(json!("1794000000000"))],
            [json!(1794000000.0), json!(1794000000.0)]
        );
        assert_eq!(reset(json!("2026-12-10T00:00:00Z")), json!(1796860800.0));
        assert_eq!(reset(json!(1794000000)), json!(1794000000.0));
        assert_eq!(reset(Value::Null), Value::Null);
    }

    #[test]
    fn codex_wham_edge_shapes() {
        // windows present but null: nothing usable, main() turns the empty list into "no active plan"
        let data = json!({"rate_limit": {"primary_window": null, "secondary_window": null}});
        assert_eq!(codex_wham(&data).unwrap(), (Vec::<Value>::new(), 0));
        assert_eq!(codex_wham(&json!({"rate_limit": null})).unwrap(), (Vec::<Value>::new(), 0));
        // a window object whose fields are all null: the fetch fails and codex() falls back to the logs
        let null_fields = json!({"rate_limit": {"primary_window": {"limit_window_seconds": null, "used_percent": null}}});
        assert_eq!(codex_wham(&null_fields), Err(Err::Other("expected a number, got null".into())));
    }

    #[test]
    fn antigravity_limits_skips_internals() {
        // a model without quotaInfo (or a displayName) is a completion internal, not a pickable model
        let models = json!({
            "claude-opus": {"displayName": "Claude Opus"},
            "tab_flash": {"quotaInfo": {"remainingFraction": 0}},
            "gemini-3-flash": {"displayName": "Gemini 3 Flash", "quotaInfo": {"remainingFraction": 0.5}}
        });
        assert_eq!(
            antigravity_limits(&models, 0.0).unwrap(),
            vec![json!({"name": "Gemini", "used": 50.0, "resets": null})]
        );
    }

    #[test]
    fn antigravity_summary_edge_shapes() {
        // a group without a display name counts as Claude & GPT; a bucket without a fraction is an "unknown" marker
        let summary = json!({"groups": [{"buckets": [{"window": "weekly"}]}]});
        assert_eq!(antigravity_summary(&summary).unwrap(), vec![json!({"name": "Claude & GPT", "unknown": true})]);
        assert_eq!(antigravity_summary(&json!({})).unwrap(), Vec::<Value>::new());
        // a "Claude & GPT 5h"-only summary replaces the fetchAvailableModels bar of the same group
        let merged = antigravity_merge(
            vec![json!({"name": "Claude & GPT", "used": 50, "resets": null})],
            vec![json!({"name": "Claude & GPT 5h", "used": 75.0, "resets": null})],
        );
        assert_eq!(merged, vec![json!({"name": "Claude & GPT 5h", "used": 75.0, "resets": null})]);
    }

    #[test]
    fn antigravity_cli_usage() {
        // the real `antigravity usage --json` output, 2026-12-02
        let out = r#"{"conversation_id":"","status":"SUCCESS","response":"...","command":{"name":"usage","data":{"description":"...","groups":[{"name":"Gemini Models","description":"...","buckets":[{"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"...","window":"weekly","remaining_fraction":0.5758439898490906,"reset_time":"2026-12-09T19:57:51Z"}]}]}}}"#;
        assert_eq!(
            antigravity_cli_limits(out).unwrap(),
            vec![json!({"name": "Gemini", "used": 42.4, "resets": t("2026-12-09T19:57:51Z"), "window": 604800})]
        );
        // two groups, a non-weekly window, and a disabled bucket that is skipped
        let two = json!({
            "status": "SUCCESS",
            "command": {"name": "usage", "data": {"groups": [
                {"name": "Gemini Models", "buckets": [{"window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-12-09T19:57:51Z"}]},
                {"name": "Claude & GPT Models", "buckets": [
                    {"window": "weekly", "remaining_fraction": 0, "reset_time": "2026-12-03T12:48:24Z"},
                    {"window": "5h", "remaining_fraction": 0.25, "reset_time": "2026-12-02T17:48:24Z"},
                    {"window": "daily", "disabled": true, "remaining_fraction": 0.9}
                ]}
            ]}}
        });
        assert_eq!(
            antigravity_cli_limits(&two.to_string()).unwrap(),
            vec![
                json!({"name": "Gemini", "used": 50.0, "resets": t("2026-12-09T19:57:51Z"), "window": 604800}),
                json!({"name": "Claude & GPT", "used": 100, "resets": t("2026-12-03T12:48:24Z"), "window": 604800}),
                json!({"name": "Claude & GPT 5h", "used": 75.0, "resets": t("2026-12-02T17:48:24Z")}), // no window for a non-weekly bucket
            ]
        );
        // anything but SUCCESS (or unparseable / missing data) is an error: antigravity() falls back to the API
        assert!(antigravity_cli_limits(r#"{"status":"ERROR","command":{"data":{"groups":[]}}}"#).is_err());
        assert!(antigravity_cli_limits("not json").is_err());
        assert!(antigravity_cli_limits(r#"{"status":"SUCCESS"}"#).is_err());
        assert!(antigravity_cli_limits(r#"{"status":"SUCCESS","command":{"data":{}}}"#).is_err());
        // malformed buckets is an error too (not "no plan")
        let groups = |b: &str| format!(r#"{{"status":"SUCCESS","command":{{"data":{{"groups":[{{"name":"Gemini Models"{b}}}]}}}}}}"#);
        assert!(antigravity_cli_limits(&groups(r#","buckets":{}"#)).is_err());
        assert!(antigravity_cli_limits(&groups("")).is_err());
        // so is a SUCCESS with no enabled bucket at all: an Ok with [] would wipe the cached bars
        // as "no active plan", so the API is tried instead (the API path refuses the same case)
        let none = Err(Err::Missing("enabled buckets".into()));
        assert_eq!(antigravity_cli_limits(&groups(r#","buckets":[]"#)), none);
        assert_eq!(antigravity_cli_limits(&groups(r#","buckets":[{"disabled":true,"remaining_fraction":0.5}]"#)), none);
        assert_eq!(antigravity_cli_limits(r#"{"status":"SUCCESS","command":{"data":{"groups":[]}}}"#), none);
    }

    #[test]
    fn antigravity_cli_signed_in() {
        let log = "I1204 server_oauth.go:226] OAuth: authenticated successfully as a@x.io\n\
                   I1204 server_oauth.go:226] OAuth: authenticated successfully as b@y.io\nI1204 done";
        assert_eq!(antigravity_cli_email(log), Some("b@y.io"));
        assert_eq!(antigravity_cli_email("You are not logged into Antigravity."), None);
    }

    #[test]
    fn antigravity_log_dir_is_private_without_xdg_runtime_dir() {
        // no other test reads XDG_RUNTIME_DIR; save and restore around the change
        let saved = env::var_os("XDG_RUNTIME_DIR");
        env::set_var("XDG_RUNTIME_DIR", "/run/user/1000");
        assert_eq!(antigravity_log_dir(), PathBuf::from("/run/user/1000"));
        env::remove_var("XDG_RUNTIME_DIR");
        // unset: the CLI log (which names the signed-in account) must not land in world-readable /tmp
        let d = antigravity_log_dir();
        assert_eq!(d, PathBuf::from(home()).join(".cache/leftovers"));
        assert!(d.is_dir(), "the fallback dir is created");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700, "private to the user");
        }
        // an empty XDG_RUNTIME_DIR counts as unset too
        env::set_var("XDG_RUNTIME_DIR", "");
        assert_eq!(antigravity_log_dir(), d);
        match saved {
            Some(v) => env::set_var("XDG_RUNTIME_DIR", v),
            None => env::remove_var("XDG_RUNTIME_DIR"),
        }
    }

    #[test]
    fn antigravity_group_names() {
        assert_eq!(antigravity_group_name("Gemini Models"), "Gemini");
        assert_eq!(antigravity_group_name("Claude & GPT Models"), "Claude & GPT");
        assert_eq!(antigravity_group_name("Gemini"), "Gemini");
        assert_eq!(antigravity_group_name(""), "");
    }

    #[test]
    fn antigravity_cli_limits_missing_fraction() {
        // a bucket without remaining_fraction (or with null) is a changed format: error, so the
        // caller falls back to the API instead of showing a wrong bar
        let bucket = |f: &str| format!(
            r#"{{"status":"SUCCESS","command":{{"data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"window":"weekly",{f}"reset_time":"2026-12-09T19:57:51Z"}}]}}]}}}}}}"#
        );
        assert_eq!(
            antigravity_cli_limits(&bucket(r#""remaining_fraction":0.5,"#)),
            Ok(vec![json!({"name": "Gemini", "used": 50.0, "resets": t("2026-12-09T19:57:51Z"), "window": 604800})])
        );
        assert_eq!(antigravity_cli_limits(&bucket("")), Err(Err::Missing("remaining_fraction".into())));
        assert_eq!(antigravity_cli_limits(&bucket(r#""remaining_fraction":null,"#)), Err(Err::Missing("remaining_fraction".into())));
    }

    #[test]
    fn antigravity_unknown_or_refilled_models() {
        // a summary bucket with no fraction hides its group: the model bar is not the weekly quota
        let models = json!({"claude-opus": {"displayName": "Claude Opus", "quotaInfo": {"remainingFraction": 1}}});
        let summary = json!({"groups": [{"displayName": "Claude and GPT models", "buckets": [{"window": "weekly"}]}]});
        assert_eq!(antigravity_merge(antigravity_limits(&models, 0.0).unwrap(), antigravity_summary(&summary).unwrap()), Vec::<Value>::new());
        // a model whose reset passed (it prints as refilled) loses to one still in use
        let now = utc(2026, 12, 10, 0, 0);
        let models = json!({
            "gemini-a": {"displayName": "A", "quotaInfo": {"remainingFraction": 0, "resetTime": "2026-12-09T19:57:51Z"}},
            "gemini-b": {"displayName": "B", "quotaInfo": {"remainingFraction": 0.4, "resetTime": "2026-12-12T23:46:03Z"}}
        });
        assert_eq!(antigravity_limits(&models, now).unwrap(), vec![json!({"name": "Gemini", "used": 60.0, "resets": t("2026-12-12T23:46:03Z")})]);
    }

    #[test]
    fn diag_hides_reply_values() {
        // parser messages quote reply values (maybe an email): only the kind reaches stderr
        assert_eq!(diag(&num(&json!({"email": "a@b.c"})).unwrap_err()), "unexpected value in the reply");
        assert_eq!(diag(&Err::Other("HTTP Error 403: Forbidden".into())), "HTTP Error 403: Forbidden");
        assert_eq!(diag(&Err::Missing("remaining_fraction".into())), "no remaining_fraction");
    }

    #[test]
    fn refill_passed_zeroes_used_after_reset() {
        // printed JSON only: a reset in the past reads as refilled; future and null resets stay
        let now = utc(2026, 12, 10, 0, 0);
        let past = t("2026-12-09T19:57:51Z");
        let future = t("2026-12-17T19:57:51Z");
        let mut limits = json!([
            {"name": "Gemini", "used": 100, "resets": past},
            {"name": "Claude & GPT", "used": 80, "resets": future},
            {"name": "Daily", "used": 100, "resets": past, "value": "$0.00 left"},
            {"name": "Credits", "used": 42, "resets": null, "value": "$3.00 left"}
        ]);
        refill_passed(&mut limits, now);
        assert_eq!(limits, json!([
            {"name": "Gemini", "used": 0, "resets": past},
            {"name": "Claude & GPT", "used": 80, "resets": future},
            {"name": "Daily", "used": 0, "resets": past},
            {"name": "Credits", "used": 42, "resets": null, "value": "$3.00 left"}
        ]));
    }

    #[test]
    fn refill_passed_keeps_unknown_used() {
        // OpenCode can report percent null: past a reset that is still "no measurement", not 0
        let now = utc(2026, 12, 10, 0, 0);
        let past = t("2026-12-09T19:57:51Z");
        let mut limits = json!([
            {"name": "5h", "used": null, "resets": past},
            {"name": "Weekly", "used": 80, "resets": past},
            {"name": "Monthly", "used": null, "resets": null}
        ]);
        refill_passed(&mut limits, now);
        assert_eq!(limits, json!([
            {"name": "5h", "used": null, "resets": past},
            {"name": "Weekly", "used": 0, "resets": past},
            {"name": "Monthly", "used": null, "resets": null}
        ]));
    }

    #[test]
    fn negative_reset_cannot_refill_the_widget_or_tray() {
        let mut limits = json!([{"name": "Session", "used": 95, "resets": -1}]);
        refill_passed(&mut limits, 100.0);
        assert_eq!(
            limits,
            json!([{"name": "Session", "used": 95, "resets": null}])
        );
    }

    #[test]
    fn refill_passed_ignores_zero_reset() {
        // An unset/epoch-0 reset (`0` / `0.0`) means "no reset" in the widget and tray;
        // refill_passed must not treat it as a 1970 reset that wipes real usage to 0.
        let now = utc(2026, 12, 10, 0, 0);
        let mut limits = json!([
            {"name": "d", "used": 25.0, "resets": 0.0},
            {"name": "Credits", "used": 40, "resets": 0, "value": "$6.00 left"}
        ]);
        let expected = limits.clone();
        refill_passed(&mut limits, now);
        assert_eq!(limits, expected);

        let d = tmp("zero-reset");
        let cache = d.join("leftovers.json");
        let fetch: fn(&str) -> Fetch = |_| Ok((String::new(), nous_limits(&json!({"usage_window": {"gauges": [{"id": "d", "used_bp": 2500, "resets_at_ms": 0}]}, "subscription": {}}))?, None));
        let rows = run(&[("Nous", d.to_str().unwrap().to_string(), fetch)], cache.to_str().unwrap(), false);
        assert_eq!(rows[0]["limits"][0]["used"], json!(25.0));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mistral_and_kiro_ignore_zero_reset() {
        let now = utc(2026, 12, 10, 0, 0);
        let mistral = mistral_limits(
            &json!({"vibe_budget": {"usage_percentage": 20.0, "initial_budget": 100.0, "currency": "EUR", "reset_at": 0}, "api_budget": null}),
            now,
        )
        .unwrap();
        assert_eq!(mistral[0]["resets"], json!(utc(2027, 1, 1, 0, 0)));
        assert_eq!(mistral[0]["window"], json!(31 * 86400));

        let kiro = kiro_limits(
            &json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 10, "usageLimit": 50, "nextDateReset": 0}]}),
            now,
        )
        .unwrap();
        assert_eq!(kiro[0]["resets"], Value::Null);
        assert!(kiro[0].get("window").is_none());
    }

    #[test]
    fn openrouter_key_limit_without_reset() {
        // a limit with no (or an unknown) limit_reset has no next reset and keeps the plain name
        let credits = json!({"total_credits": 20, "total_usage": 4.9});
        let now = utc(2026, 11, 6, 18, 30);
        for info in [
            json!({"limit": 20, "limit_remaining": 18.5}),
            json!({"limit": 20, "limit_reset": "fortnightly", "limit_remaining": 18.5}),
        ] {
            assert_eq!(
                openrouter_limits(&credits, &info, now).unwrap()[1],
                json!({"name": "Key limit", "used": 7.5, "resets": null, "value": "$1.50/$20"})
            );
        }
    }

    #[test]
    fn grok_zero_usage() {
        // 0% used is a live bar; only a MISSING creditUsagePercent means no bar
        let live = json!({"creditUsagePercent": 0, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2026-11-14T18:59:33.334+00:00"}});
        assert_eq!(
            grok_limits(&live).unwrap(),
            vec![json!({"name": "Weekly", "used": 0, "resets": t("2026-11-14T18:59:33.334+00:00"), "window": 604800})]
        );
    }

    #[test]
    fn truthy_and_to_i64() {
        for falsy in [Value::Null, json!(false), json!(0), json!(0.0), json!(-0.0), json!(""), json!([]), json!({})] {
            assert!(!truthy(&falsy), "{falsy} should be falsy");
        }
        for truthy_v in [json!(true), json!(1), json!("x"), json!([0]), json!({"a": 0})] {
            assert!(truthy(&truthy_v), "{truthy_v} should be truthy");
        }
        // Python's int() reads numeric strings; the port only reads numbers and everything else is 0
        assert_eq!(to_i64(&json!(5)), 5);
        assert_eq!(to_i64(&json!(2.7)), 2);
        assert_eq!(to_i64(&json!("5")), 0);
        assert_eq!(to_i64(&json!(1e19)), 9223372036854775807i64);
    }

    #[test]
    fn ts_str_variants() {
        // an offset-less time reads as UTC (documented divergence: Python reads it as local time)
        assert_eq!(ts_str("2026-11-08T17:00:00").unwrap(), utc(2026, 11, 8, 17, 0));
        // nine fractional digits truncate to microseconds, like Python's fromisoformat
        assert_eq!(ts_str("2026-11-08T17:00:00.123456789Z").unwrap(), t("2026-11-08T17:00:00.123456Z"));
        // a bare date is not accepted here (Python's fromisoformat would take it)
        assert!(ts_str("2026-11-08").is_err());
    }

    #[test]
    fn when_compares_instants_not_text() {
        // mixed offsets compared as text get it wrong ('.' < 'Z'); parsed, they are instants
        assert!(when(&json!("2026-11-14T18:59:33.334+00:00")) > when(&json!("2026-11-14T18:59:33Z")));
        assert_eq!(when(&json!("2026-11-14T18:59:33.334+00:00")), Some(t("2026-11-14T18:59:33.334Z")));
        assert_eq!(when(&json!("2026-11-14T20:59:33.334+02:00")), when(&json!("2026-11-14T18:59:33.334Z")));
        assert_eq!(when(&json!(1798000000)), Some(1798000000.0));
        assert_eq!(when(&json!(null)), None);
        assert_eq!(when(&json!("garbage")), None);
    }

    #[test]
    fn grok_proxy_accepts_numeric_and_iso_expiries() {
        let d = tmp("grok-expiry");
        let p = d.to_str().unwrap();
        // No key: a fresh login stops at key validation before any network request.
        for expiry in [json!(253402300799_i64), json!("9999-12-31T23:59:59Z")] {
            let file = json!({"old": {"expires_at": "2000-01-01T00:00:00Z"}, "new": {"expires_at": expiry}});
            fs::write(d.join("auth.json"), file.to_string()).unwrap();
            assert_eq!(why("Grok Build", &grok_proxy(p).unwrap_err()), "missing or invalid key in saved login");
        }
        fs::write(d.join("auth.json"), r#"{"bad":{"expires_at":"garbage"}}"#).unwrap();
        assert_eq!(why("Grok Build", &grok_proxy(p).unwrap_err()), "missing or invalid expires_at in saved login");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn grok_active_picks_the_latest_login_by_instant() {
        // string-compare would rank the ".334+00:00" entry below the "Z" one; parsed, the +02:00
        // entry is the same instant as the .334Z one, so a genuinely later one must win
        let file = json!({
            "old": {"expires_at": "2026-11-14T18:59:33Z", "key": {"token": "k1"}, "email": "a@x"},
            "newer": {"expires_at": "2026-11-14T18:59:33.334+00:00", "key": {"token": "k2"}, "email": "b@x"},
            "newest": {"expires_at": "2026-11-14T21:00:00+02:00", "key": {"token": "k3"}, "email": "c@x"},
            "broken": {"expires_at": 12345, "key": {"token": "k4"}},
        });
        assert_eq!(grok_active(&file).unwrap().unwrap()["email"], json!("c@x"));
        // equal instants in different offsets: the first one wins (no strict >)
        let tie = json!({
            "a": {"expires_at": "2026-11-14T20:59:33.334+02:00", "email": "a@x"},
            "b": {"expires_at": "2026-11-14T18:59:33.334Z", "email": "b@x"},
        });
        assert_eq!(grok_active(&tie).unwrap().unwrap()["email"], json!("a@x"));
        // an unreadable expiry never wins over one that parses
        let file2 = json!({"a": {"expires_at": "garbage"}, "b": {"expires_at": "2026-11-14T18:59:33Z"}});
        assert_eq!(grok_active(&file2).unwrap().unwrap()["expires_at"], json!("2026-11-14T18:59:33Z"));
        assert_eq!(grok_active(&json!({})).unwrap(), None);
        // a MISSING expiry sorts lowest too: it neither wins nor fails the whole file — one
        // malformed saved login (older CLI shape, partial write) must not hide a valid one
        assert!(grok_active(&json!({"a": {}})).unwrap().is_some()); // the only entry: it is picked
        let mixed = json!({"bad": {}, "good": {"expires_at": "2026-11-14T18:59:33Z", "key": "k"}});
        assert_eq!(grok_active(&mixed).unwrap().unwrap()["key"], json!("k"), "the entry without expires_at does not hide the valid login");
        // an entry with a parseable expiry beats one without, whatever the object's order
        let mixed2 = json!({"worse": {}, "bad": {"expires_at": "2027-01-01T00:00:00Z"}});
        assert_eq!(grok_active(&mixed2).unwrap().unwrap()["expires_at"], json!("2027-01-01T00:00:00Z"));
    }

    #[test]
    fn used_is_clamped_to_0_100() {
        let now = 0.0;
        let row_of = |used: Value| row("fx", "/h/.fx", &Ok((String::new(), vec![json!({"name": "X", "used": used, "resets": null})], None)), &Map::new(), now).unwrap();
        // over 100 (a fraction over 1, spent over total) clamps to 100, in the row and the cache update
        let (provider, update) = row_of(json!(150.0));
        assert_eq!(provider["limits"][0]["used"], json!(100.0));
        assert_eq!(update.unwrap()["limits"][0]["used"], json!(100.0));
        // negative clamps to 0
        assert_eq!(row_of(json!(-5.0)).0["limits"][0]["used"], json!(0.0));
        // null stays null (no measurement)
        assert_eq!(row_of(json!(null)).0["limits"][0]["used"], Value::Null);
        // the cached limits an error row shows are clamped too
        let mut cache = Map::new();
        cache.insert("fx:/h/.fx".to_string(), json!({"account": "", "limits": [{"name": "X", "used": 250.0, "resets": null}]}));
        let (provider, update) = row("fx", "/h/.fx", &Err(Err::Other("HTTP Error 429: Too Many Requests".into())), &cache, now).unwrap();
        assert_eq!(provider["limits"][0]["used"], json!(100.0));
        assert!(update.is_none());
    }

    #[test]
    fn error_row_keeps_window_on_cached_limits() {
        let now = utc(2026, 12, 9, 22, 0);
        let err = Err(Err::Other("HTTP Error 429: Too Many Requests".into()));
        // a cache entry written after `window` existed: the error row shows it verbatim
        let mut cache = Map::new();
        cache.insert(
            "Claude:/h/.claude".to_string(),
            json!({"account": "a@e", "limits": [
                {"name": "Session", "used": 12.0, "resets": now + 16000.0, "window": 18000},
                {"name": "Weekly", "used": 40.0, "resets": now + 200000.0, "window": 604800},
            ]}),
        );
        let (provider, _) = row("Claude", "/h/.claude", &err, &cache, now).unwrap();
        assert_eq!(provider["limits"][0]["window"], json!(18000));
        assert_eq!(provider["limits"][1]["window"], json!(604800));
        // a cache entry from BEFORE `window` was reported (e.g. Claude has been 429ing since):
        // the fixed windows are static, so the error row backfills them and keeps the marker
        let mut old = Map::new();
        old.insert(
            "Claude:/h/.claude".to_string(),
            json!({"account": "a@e", "limits": [
                {"name": "Session", "used": 1.0, "resets": now + 16000.0},
                {"name": "Weekly", "used": 42.0, "resets": now + 200000.0},
                {"name": "Weekly Opus", "used": 7.0, "resets": now + 300000.0},
                {"name": "Weekly Fable", "used": 5.0, "resets": now + 300000.0, "extra": true}, // an extra window: no length known
            ]}),
        );
        let (provider, _) = row("Claude", "/h/.claude", &err, &old, now).unwrap();
        assert_eq!(provider["limits"][0]["window"], json!(18000));
        assert_eq!(provider["limits"][1]["window"], json!(604800));
        assert_eq!(provider["limits"][2]["window"], json!(604800));
        assert!(provider["limits"][3].get("window").is_none(), "extra windows keep no length, like a live fetch");
        // Grok Build's weekly bar gets its 7d window backfilled the same way
        let mut grok = Map::new();
        grok.insert("Grok Build:/h/.grok".to_string(), json!({"account": "", "limits": [{"name": "Weekly", "used": 21.0, "resets": now + 500000.0}]}));
        let (provider, _) = row("Grok Build", "/h/.grok", &err, &grok, now).unwrap();
        assert_eq!(provider["limits"][0]["window"], json!(604800));
        // pay-as-you-go money never gets one: OpenRouter's key budget is marker-less even cached —
        // including a cache entry written before the fix, which still carries `window` on the key cap
        let mut or = Map::new();
        or.insert("OpenRouter:openrouter".to_string(), json!({"account": "", "limits": [
            {"name": "Credits", "used": 32.9, "resets": null, "value": "$13.42 left"},
            {"name": "Key this month", "used": 3.5, "resets": utc(2027, 1, 1, 0, 0), "value": "$0.70/$20", "window": 2678400},
        ]}));
        let (provider, _) = row("OpenRouter", "openrouter", &err, &or, now).unwrap();
        assert!(provider["limits"].as_array().unwrap().iter().all(|l| l.get("window").is_none()),
            "a cached OpenRouter window must be dropped on the error row, not drawn");
    }

    #[test]
    fn empty_but_present_replies_are_format_changes_not_no_plan() {
        // Kiro: a null/non-array list, or a non-empty one without any numbers, errors instead of
        // returning [] ("no active plan" would wipe the cache); an empty list is a real no-plan
        assert_eq!(kiro_limits(&json!({"usageBreakdownList": null}), 0.0), Err(Err::Missing("usageBreakdownList".into())));
        assert_eq!(kiro_limits(&json!({"usageBreakdownList": {}}), 0.0), Err(Err::Missing("usageBreakdownList".into())));
        assert_eq!(
            kiro_limits(&json!({"usageBreakdownList": [{"displayNamePlural": "Credits"}]}), 0.0),
            Err(Err::Missing("usage numbers in usageBreakdownList".into()))
        );
        assert_eq!(kiro_limits(&json!({"usageBreakdownList": []}), 0.0).unwrap(), Vec::<Value>::new());
        // Nous: gauges present but none with a numeric used_bp
        assert_eq!(
            nous_limits(&json!({"usage_window": {"gauges": [{"id": "bad", "label": "Bad"}]}, "subscription": {}})),
            Err(Err::Missing("gauges with used_bp".into()))
        );
        // OpenCode: {"usage": {}} has no window keys
        assert_eq!(opencode_limits(&json!({"usage": {}})), Err(Err::Missing("usage windows".into())));
    }

    #[test]
    fn one_bad_optional_field_does_not_fail_the_provider() {
        // Claude: a numeric `ends_at` in one grant must not fail the whole parse
        let now = utc(2026, 11, 10, 0, 0);
        let data = json!({"cedar_ember": {"eligible": true, "grants": [
            {"usable_now": true, "resets_left": 2, "ends_at": 1798761600},
            {"usable_now": true, "resets_left": 3, "ends_at": "2026-12-01T00:00:00Z"}
        ]}});
        assert_eq!(claude_parse(&data, now).unwrap().1, 5); // both grants count now
        // Codex: an odd id_token loses only the email label, not the live fetch or the log fallback
        let d = tmp("codex-odd-id");
        let p = d.to_str().unwrap();
        fs::write(d.join("auth.json"), r#"{"tokens": {"id_token": "not-a-jwt"}}"#).unwrap();
        fs::create_dir_all(d.join("sessions/2026/11/08")).unwrap();
        fs::write(
            d.join("sessions/2026/11/08/rollout-a.jsonl"),
            r#"{"payload":{"rate_limits":{"primary":{"window_minutes":43200,"used_percent":20,"resets_at":1794000000}}}}"#,
        )
        .unwrap();
        let (account, limits, tickets) = super::codex(p).unwrap();
        assert_eq!(account, ""); // no email, but the fallback still ran
        assert_eq!(limits, vec![json!({"name": "Monthly", "used": 20, "resets": 1794000000.0, "window": 2592000, "live_error": "missing or invalid access_token in saved login"})]);
        assert_eq!(tickets, None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_write_error_leaves_no_temp_file() {
        // the temp path occupied (here: by a directory) makes the open fail: the error is returned
        // and the cleanup runs on every error path, not just a failed rename
        let d = tmp("cachewrite2");
        let path = d.join("leftovers.json");
        let path = path.to_str().unwrap();
        fs::create_dir_all(d.join(format!("leftovers.json.{}", std::process::id()))).unwrap();
        assert!(cache_write(path, &Map::new()).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dir_listing() {
        let d = tmp("dirs");
        fs::create_dir_all(d.join(".hidden")).unwrap();
        fs::create_dir_all(d.join(".claude")).unwrap(); // the default dir: same length as the prefix
        fs::create_dir_all(d.join(".claude-3")).unwrap();
        fs::create_dir_all(d.join(".claude-2")).unwrap();
        fs::create_dir_all(d.join("a/shadow")).unwrap();
        fs::create_dir_all(d.join("b")).unwrap();
        fs::write(d.join(".claude.json"), "{}").unwrap(); // a file, not a dir
        // subdirs hides dot dirs and sorts; dirs_with_prefix needs at least one extra character and a dir
        assert_eq!(subdirs(&d), vec![d.join("a"), d.join("b")]);
        let p = d.to_str().unwrap();
        assert_eq!(dirs_with_prefix(p, ".claude"), vec![format!("{p}/.claude-2"), format!("{p}/.claude-3")]);
        assert_eq!(dirs_with_prefix(p, ".nonexistent"), Vec::<String>::new());
        assert_eq!(star_sub(p, "shadow"), vec![d.join("a").join("shadow").to_string_lossy().into_owned()]);
        assert_eq!(star_sub(p, "nothing"), Vec::<String>::new());
        let _ = fs::remove_dir_all(&d);
    }

    // ---- the Claude CLI version is never a placeholder: install spots first, then a pinned version ----

    #[test]
    fn claude_version_is_never_x() {
        // whatever this machine has on PATH, the User-Agent gets a real version shape, never
        // "x": a placeholder makes Anthropic treat the request as another surface and leave out
        // the free-reset grants (the reset tickets)
        let v = claude_version();
        assert_ne!(v, "x");
        assert!(v.starts_with(|c: char| c.is_ascii_digit()), "not a version: {v}");
        assert_ne!(CLAUDE_CLI_PINNED_VERSION, "x");
        assert!(CLAUDE_CLI_PINNED_VERSION.starts_with(|c: char| c.is_ascii_digit()));
    }

    #[test]
    fn version_at_reads_the_binary_name_or_asks_it() {
        let d = tmp("claude-version");
        // nothing there, and a plain non-executable file, give no version
        assert_eq!(version_at(&d.join("claude")), None);
        // the native install names the binary after its version: read the name, don't run it
        let native = d.join("9.9.9");
        fs::write(&native, "not a real binary").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&native, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(version_at(&native).as_deref(), Some("9.9.9"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    #[cfg(unix)]
    fn version_at_asks_a_shim() {
        let d = tmp("claude-version-shim");
        // an npm-style shim: the name carries no version, so run it and take the first word
        let shim = d.join("claude");
        fs::write(&shim, "#!/bin/sh\necho '8.8.8 (Claude Code)'\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(version_at(&shim).as_deref(), Some("8.8.8"));
        // a link runs as itself, not as its canonical target (on Windows that is the \\?\ form
        // cmd.exe rejects): this script only answers when started under the link's name
        let real = d.join("cli.sh");
        fs::write(&real, "#!/bin/sh\n[ \"$(basename \"$0\")\" = claude-link ] && echo '6.6.6'\n").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&real, d.join("claude-link")).unwrap();
        assert_eq!(version_at(&d.join("claude-link")).as_deref(), Some("6.6.6"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    #[cfg(windows)]
    fn version_at_runs_a_cmd_shim_under_a_path_with_spaces() {
        // the npm shim in a profile like C:\Users\first last\AppData\Roaming\npm: the canonical
        // \\?\ path and cmd /C's quote stripping each lost the version here
        let d = tmp("claude version cmd").join("first last");
        fs::create_dir_all(&d).unwrap();
        let shim = d.join("claude.cmd");
        fs::write(&shim, "@echo 5.5.5 (Claude Code)\r\n").unwrap();
        assert_eq!(version_at(&shim).as_deref(), Some("5.5.5"));
        let _ = fs::remove_dir_all(d.parent().unwrap());
    }

    #[test]
    fn npm_shim_version_reads_the_package_json_next_to_the_shim() {
        let d = tmp("npm-shim");
        assert_eq!(npm_shim_version_at(d.to_str().unwrap()), None); // no package.json, no shim
        let pkg = d.join("npm/node_modules/@anthropic-ai/claude-code/package.json");
        fs::create_dir_all(pkg.parent().unwrap()).unwrap();
        fs::write(&pkg, r#"{"name":"@anthropic-ai/claude-code","version":"7.7.7"}"#).unwrap();
        assert_eq!(npm_shim_version_at(d.to_str().unwrap()).as_deref(), Some("7.7.7"));
        // a non-version "version" is ignored, not passed on
        fs::write(&pkg, r#"{"version":"latest"}"#).unwrap();
        assert_eq!(npm_shim_version_at(d.to_str().unwrap()), None);
        let _ = fs::remove_dir_all(&d);
    }

    // ---- the cache never breaks the run: empty, half-written, not JSON, older shape, future times ----

    #[test]
    fn cache_read_shapes() {
        let d = tmp("cache");
        let p = d.join("leftovers.json");
        let path = p.to_str().unwrap();
        // missing file, empty file, half-written JSON, not JSON, and a non-object (older shape):
        // all just an empty cache
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        fs::write(&p, "").unwrap();
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        fs::write(&p, r#"{"Claude:/h/.claude": {"account": "a@e", "limits""#).unwrap();
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        fs::write(&p, "hello, not json").unwrap();
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        fs::write(&p, "[]").unwrap();
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        fs::write(&p, "null").unwrap();
        assert_eq!(Value::Object(cache_read(path)), json!({}));
        // odd entries and a reset time in the far future are kept as-is: main() only reads them with .get()
        let future = json!({"Codex:/h/.codex": {"account": "", "limits": [{"name": "Monthly", "used": 1, "resets": 253402300799i64}]}});
        fs::write(&p, future.to_string()).unwrap();
        assert_eq!(Value::Object(cache_read(path)), future);
        let junk = json!({"Claude:/h/.claude": "garbage", "Grok:/h/.grok": 5});
        fs::write(&p, junk.to_string()).unwrap();
        assert_eq!(Value::Object(cache_read(path)), junk);
        // the way main() consumes a junk entry: no object -> the default, no tickets -> 0
        let cache = cache_read(path);
        assert!(cache.get("Claude:/h/.claude").and_then(Value::as_object).is_none());
        assert_eq!(
            cache.get("Claude:/h/.claude").and_then(|c| c.get("tickets")).cloned().unwrap_or(json!(0)),
            json!(0)
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_write_roundtrip() {
        let d = tmp("cachewrite");
        let path = d.join("sub/dir/leftovers.json");
        let path = path.to_str().unwrap();
        let mut cache = Map::new();
        cache.insert("Claude:/h/.claude".into(), json!({"account": "a@e", "limits": [], "tickets": 0}));
        cache_write(path, &cache).unwrap(); // makes the missing parents too
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777, 0o600); // holds account emails
        assert_eq!(Value::Object(cache_read(path)), Value::Object(cache));
        // the pid-suffixed temp file is gone after the rename, so two runs can't collide
        let names: Vec<String> = fs::read_dir(d.join("sub/dir"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["leftovers.json"]);
        // a second run replaces the file atomically (truncate + rename)
        let mut next = Map::new();
        next.insert("Grok:/h/.grok".into(), json!({"account": "", "limits": []}));
        cache_write(path, &next).unwrap();
        assert_eq!(Value::Object(cache_read(path)), Value::Object(next.clone()));
        // a failed rename (here: a directory sits at the path) leaves no temp file behind
        let blocked = d.join("blocked");
        fs::create_dir_all(blocked.join("x")).unwrap();
        assert!(cache_write(blocked.to_str().unwrap(), &next).is_err());
        assert!(!d.join(format!("blocked.{}", std::process::id())).exists(), "temp file left behind");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn panicked_fetch_becomes_an_error_row() {
        // the tray runs report() in-process: a parser panic must cost one row, not the app
        let row = std::thread::spawn(|| -> (&'static str, String, Fetch) { panic!("unexpected reply") }).join();
        let (name, d, fetched) = joined("Claude", "/h/.claude", row);
        assert_eq!((name, d.as_str()), ("Claude", "/h/.claude"));
        assert!(matches!(fetched, Err(Err::Other(_))));
        let ok = std::thread::spawn(|| -> (&'static str, String, Fetch) { ("Codex", "/c".into(), Ok(("a".into(), vec![], None))) }).join();
        assert!(joined("Codex", "/c", ok).2.is_ok());
    }

    #[test]
    fn cache_migrates_grok_to_grok_build() {
        let mut cache = serde_json::from_value::<Map<String, Value>>(json!({
            "Claude:/h/.claude": {"account": "a@e", "limits": []},
            "Grok:/h/.grok": {"account": "g@e", "limits": [{"name": "Weekly", "used": 25.0, "resets": null}], "tickets": 0},
        }))
        .unwrap();
        migrate_cache(&mut cache);
        assert_eq!(
            Value::Object(cache),
            json!({
                "Claude:/h/.claude": {"account": "a@e", "limits": []},
                "Grok Build:/h/.grok": {"account": "g@e", "limits": [{"name": "Weekly", "used": 25.0, "resets": null}], "tickets": 0},
            })
        );

        // When a newer "Grok Build:" entry already exists, drop the old "Grok:" one without overwriting.
        let mut both = serde_json::from_value::<Map<String, Value>>(json!({
            "Grok:/h/.grok": {"account": "old@e", "limits": []},
            "Grok Build:/h/.grok": {"account": "new@e", "limits": [{"name": "Weekly", "used": 10.0, "resets": null}]},
        }))
        .unwrap();
        migrate_cache(&mut both);
        assert_eq!(
            Value::Object(both),
            json!({
                "Grok Build:/h/.grok": {"account": "new@e", "limits": [{"name": "Weekly", "used": 10.0, "resets": null}]},
            })
        );
    }

    // ---- absurd numbers still print valid JSON ----

    #[test]
    fn absurd_numbers_stay_valid_json() {
        // serde_json refuses to PARSE 1e999 ("number out of range"), so num() never sees an infinite
        // value; but finite extremes can still overflow the maths below. json!() maps non-finite
        // floats to null: no panic, and the printed JSON stays valid.
        assert_eq!(antigravity_used(Some(&json!(1e308))).unwrap().unwrap().1, json!(null)); // 100*(1-1e308) -> -inf
        assert_eq!(antigravity_used(Some(&json!(-1e308))).unwrap().unwrap().1, json!(null)); // 100*(1+1e308) -> inf
        assert!(round1(f64::NAN).is_nan()); // round1 passes NaN through; json!() turns it into null
        // openrouter: 100*spent/total overflows to inf -> null used, and "left" clamps to $0.00
        let limits = openrouter_limits(
            &json!({"total_credits": 1e-300, "total_usage": 1e300}),
            &json!({"limit": null}),
            now(),
        )
        .unwrap();
        assert_eq!(limits, vec![json!({"name": "Credits", "used": null, "resets": null, "value": "$0.00 left"})]);
        assert!(serde_json::to_string(&limits).is_ok());
    }

    #[test]
    fn reset_times_far_past_and_future() {
        // past and far-future reset times pass through unchanged; the widget owns the countdown
        let now = utc(2026, 11, 29, 12, 0);
        let data = json!({
            "five_hour": {"utilization": 1, "resets_at": "9999-12-31T23:59:59Z"},
            "seven_day": {"utilization": 2, "resets_at": "2000-01-01T00:00:00+00:00"}
        });
        let (limits, _) = claude_parse(&data, now).unwrap();
        assert_eq!(limits[0]["resets"], t("9999-12-31T23:59:59Z"));
        assert_eq!(limits[1]["resets"], t("2000-01-01T00:00:00+00:00"));
    }

    // ---- one provider failing must not take the rest down: every fetch returns Err, never panics ----

    #[test]
    fn fetch_errors_before_network() {
        // every branch here fails on the login file, before any request is made
        let d = tmp("fetch-err");
        let p = d.to_str().unwrap();
        // missing login files
        assert_eq!(super::claude(p), Err(Err::NotFound));
        assert_eq!(super::codex(p), Err(Err::NotFound));
        // grok_proxy, not grok: the proxy validation must not fall through to the Cursor dashboard
        // (that would read the real ~/.config/cursor/auth.json and touch the network)
        assert_eq!(super::grok_proxy(p), Err(Err::NotFound)); // super::: the test fn grok() above shadows it
        assert_eq!(super::antigravity(p), Err(Err::NotFound)); // same, for the test fn antigravity()
        // empty / wrong-shaped login files: typed errors, no panic
        fs::write(d.join(".credentials.json"), "{}").unwrap();
        assert_eq!(super::claude(p), Err(Err::NotFound));
        fs::write(d.join("auth.json"), "{}").unwrap();
        assert_eq!(super::grok_proxy(p), Err(Err::NotFound));
        fs::write(d.join("auth.json"), r#"{"tokens": {}}"#).unwrap();
        assert_eq!(why("Grok Build", &super::grok_proxy(p).unwrap_err()), "missing or invalid expires_at in saved login");
        // the API fallback path, directly (antigravity() would try the real CLI first on a dev machine)
        fs::write(d.join("acp_token.json"), "{}").unwrap();
        assert_eq!(super::antigravity_api(p), Err(Err::Missing("client_id".into())));
        // fx: no login file hides the card; logged in but no CLI is an ordinary error (cached bars stay)
        let (auth, cli) = (d.join("fx-auth.json"), d.join("no-such-fx"));
        let (auth, cli) = (auth.to_str().unwrap(), cli.to_str().unwrap());
        assert_eq!(super::fx_with(auth, cli), Err(Err::NotFound));
        fs::write(auth, "{}").unwrap();
        assert_eq!(super::fx_with(auth, cli), Err(Err::Other("fx CLI not found".into())));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn codex_live_failure_falls_back_to_logs() {
        let d = tmp("codex-fallback");
        let p = d.to_str().unwrap();
        // tokens without an access token: codex_live fails before any request, and the newest session
        // log still has the numbers from the last real run
        fs::write(d.join("auth.json"), r#"{"tokens": {"id_token": "x.eyJlbWFpbCI6InVzZXJAZXhhbXBsZS5jb20ifQ.y"}}"#)
            .unwrap();
        fs::create_dir_all(d.join("sessions/2026/11/08")).unwrap();
        fs::write(
            d.join("sessions/2026/11/08/rollout-a.jsonl"),
            r#"{"payload":{"rate_limits":{"primary":{"window_minutes":43200,"used_percent":20,"resets_at":1794000000}}}}"#,
        )
        .unwrap();
        assert_eq!(
            super::codex(p).unwrap(),
            ("user@example.com".to_string(), vec![json!({"name": "Monthly", "used": 20, "resets": 1794000000.0, "window": 2592000, "live_error": "missing or invalid access_token in saved login"})], None)
        );
        // without any log the original error comes back instead of a panic
        fs::remove_dir_all(d.join("sessions")).unwrap();
        assert_eq!(super::codex(p), Err(Err::LoginField("access_token")));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn codex_session_log_fallback_row_is_stale() {
        // the fallback returns no ticket count; a live Codex fetch always does
        assert!(row_is_stale("Codex", &None));
        assert!(!row_is_stale("Codex", &Some(3)));
        // every other provider returns no count on a fresh fetch too
        assert!(!row_is_stale("fx", &None));
        assert!(!row_is_stale("OpenCode", &None));
    }

    #[test]
    fn stale_row_prefers_live_cache_and_never_writes_it() {
        let now = utc(2026, 12, 10, 0, 0);
        let d = "/h/.codex";
        let log = vec![json!({"name": "Weekly", "used": 40, "resets": null})];
        // a live fetch was cached (carries `fetched`), then the live fetch fails and the session log
        // has older numbers: the row shows the cached ones, marked stale, and the cache is untouched
        let mut cache = Map::new();
        cache.insert(
            format!("Codex:{d}"),
            json!({"account": "a@e", "fetched": now - 300.0,
                   "limits": [{"name": "Weekly", "used": 97, "resets": null}], "tickets": 2}),
        );
        let (provider, update) = row("Codex", d, &Ok(("a@e".to_string(), log.clone(), None)), &cache, now).unwrap();
        assert_eq!(provider["stale"], json!(true));
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 97, "resets": null}])); // the cached live numbers
        assert_eq!(provider["tickets"], json!(2)); // the cached count is kept for display
        assert_eq!(provider["tickets_fetched"], json!(now - 300.0));
        assert!(provider.get("fetched").is_none());
        assert!(update.is_none(), "a stale row must not overwrite the cache");
        assert!(provider.get("offline").is_none(), "a 429 fallback is not marked offline");
        let limited = vec![json!({"name":"Weekly","used":40,"live_error":"HTTP Error 429: Too Many Requests"})];
        let (provider, _) = row("Codex", d, &Ok(("a@e".into(), limited, None)), &cache, now).unwrap();
        assert_eq!(provider["answered"], true);
        assert!(provider["limits"][0].get("live_error").is_none());
        let down = vec![json!({"name": "Weekly", "used": 40, "resets": null, "offline": true})];
        let (provider, _) = row("Codex", d, &Ok(("a@e".to_string(), down, None)), &cache, now).unwrap();
        assert_eq!(provider["offline"], json!(true));
        assert!(provider["limits"][0].get("offline").is_none(), "the mark stays off the bar");
        assert_eq!(provider["limits"][0]["used"], 97, "cached bars still win");
        // a legacy cache entry without `fetched` is not a live one: the log's own numbers show
        let mut legacy = Map::new();
        legacy.insert(format!("Codex:{d}"), json!({"account": "a@e", "limits": [{"name": "Weekly", "used": 55, "resets": null}]}));
        let (provider, update) = row("Codex", d, &Ok(("a@e".to_string(), log.clone(), None)), &legacy, now).unwrap();
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 40, "resets": null}]));
        assert!(update.is_none());
        // A missing cache cannot distinguish a first login from a switch after cache deletion.
        let failed = vec![json!({"name":"Weekly","used":40,"live_error":"timed out"})];
        let (provider, update) = row("Codex", d, &Ok(("a@e".into(), failed, None)), &Map::new(), now).unwrap();
        assert_eq!(provider["error"], "timed out");
        assert_eq!(provider["limits"], json!([]));
        assert!(update.is_none());
        // a different account under the same dir must not show that folder's session-log numbers
        let switched = vec![json!({"name": "Weekly", "used": 40, "resets": null, "live_error": "HTTP Error 429: Too Many Requests"})];
        let (provider, update) = row("Codex", d, &Ok(("b@e".to_string(), switched, None)), &cache, now).unwrap();
        assert_eq!(provider["error"], "HTTP Error 429: Too Many Requests");
        assert!(provider.get("stale").is_none());
        assert_ne!(provider["limits"], json!([{"name": "Weekly", "used": 40, "resets": null}]));
        assert!(update.is_none());
        // a live fetch writes an update carrying `fetched` (and its ticket count)
        let (provider, update) = row("Codex", d, &Ok(("a@e".to_string(), log.clone(), Some(3))), &cache, now).unwrap();
        assert!(provider.get("stale").is_none());
        let update = update.unwrap();
        assert_eq!(update["fetched"], json!(now));
        assert_eq!(update["tickets"], json!(3));
        assert_eq!(update["limits"], json!([{"name": "Weekly", "used": 40, "resets": null}]));
        // every other provider's fresh Ok carries `fetched` too, and drops its absent ticket count
        // so cache_merge keeps the stored one
        let (_, update) = row("fx", "/h/.fx", &Ok((String::new(), log.clone(), None)), &Map::new(), now).unwrap();
        let update = update.unwrap();
        assert_eq!(update["fetched"], json!(now));
        assert!(update.get("tickets").is_none());
    }

    #[test]
    fn codex_error_row_checks_cached_identity() {
        let _guard = CACHE_ID_TEST.lock().unwrap();
        let error = "HTTP Error 429: Too Many Requests";
        let limits = json!([{"name": "Weekly", "used": 97, "resets": null}]);
        for (current, stored, reuse) in [
            ("acc-2", Some("acc-1"), false),
            ("acc-2", Some("acc-2"), true),
            ("acc-2", None, false),
            ("", Some("acc-1"), true),
        ] {
            cache_ids().lock().unwrap().clear();
            note_cache_id("Codex", "swap", current.into());
            let mut entry = json!({"account": "old@x", "limits": limits, "tickets": 2});
            if let Some(id) = stored {
                entry["id"] = json!(id);
            }
            let mut cache = Map::new();
            cache.insert("Codex:swap".into(), entry);
            let (provider, update) = row("Codex", "swap", &Err(Err::Other(error.into())), &cache, 0.0).unwrap();
            assert_eq!(provider["error"], error);
            assert!(provider.get("id").is_none());
            assert!(update.is_none());
            if reuse {
                assert!(provider["account"] == "old@x");
                assert_eq!(provider["limits"], limits);
                assert_eq!(provider["tickets"], 2);
                let expected = if current.is_empty() { stored.unwrap_or("acc-1") } else { current };
                assert_eq!(provider["who"], json!(who_tag(expected)));
            } else {
                assert!(provider["account"] == "");
                assert_eq!(provider["limits"], json!([]));
                assert!(provider.get("tickets").is_none());
            }
        }
        cache_ids().lock().unwrap().clear();
    }

    static CACHE_ID_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn codex_cache_identity_survives_malformed_id_token() {
        let _guard = CACHE_ID_TEST.lock().unwrap();
        // A malformed id_token blanks the email label, but tokens.account_id still identifies the
        // account: the stale fallback row shows the same account's cached live limits, and the
        // cache identity is never printed in the provider row.
        let now = utc(2026, 12, 10, 0, 0);
        let d = tmp("codex-id");
        let p = d.to_str().unwrap();
        // what codex() captures from its auth.json snapshot: the account_id, keyed by Provider:dir
        let auth = |id: &str| note_cache_id("Codex", p, id.into());
        let log = vec![json!({"name": "Weekly", "used": 40, "resets": null})];
        let mut cache = Map::new();
        cache.insert(
            format!("Codex:{p}"),
            json!({"account": "a@e", "id": "acc-1", "fetched": now - 300.0,
                   "limits": [{"name": "Weekly", "used": 97, "resets": null}], "tickets": 2}),
        );
        auth("acc-1");
        let (provider, update) = row("Codex", p, &Ok((String::new(), log.clone(), None)), &cache, now).unwrap();
        assert_eq!(provider["stale"], json!(true));
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 97, "resets": null}])); // cached live numbers
        assert_eq!(provider["tickets"], json!(2));
        assert!(update.is_none());
        assert!(provider.get("id").is_none(), "the identity is cache-only, never in the provider row");
        // a different account_id under the same dir must not show the previous login's log numbers
        auth("acc-2");
        let switched = vec![json!({"name": "Weekly", "used": 40, "resets": null, "live_error": "timed out"})];
        let (provider, update) = row("Codex", p, &Ok((String::new(), switched, None)), &cache, now).unwrap();
        assert_eq!(provider["error"], "timed out");
        assert_eq!(provider["limits"], json!([]));
        assert!(provider.get("stale").is_none());
        assert!(provider.get("tickets").is_none());
        assert!(update.is_none());
        // a live fetch with a blank label still updates the cache, storing the id
        auth("acc-1");
        let (provider, update) = row("Codex", p, &Ok((String::new(), log.clone(), Some(5))), &cache, now).unwrap();
        assert!(provider.get("stale").is_none());
        assert!(provider.get("id").is_none());
        assert_eq!(provider["who"], json!(who_tag("acc-1")));
        assert_ne!(who_tag("acc-1"), who_tag("acc-2"));
        let update = update.unwrap();
        assert_eq!(update["id"], json!("acc-1"));
        assert_eq!(update["account"], json!(""));
        assert_eq!(update["fetched"], json!(now));
        assert_eq!(update["tickets"], json!(5));
        // a legacy entry without `id` still matches by label when the label is present…
        let mut legacy = Map::new();
        legacy.insert(format!("Codex:{p}"), json!({"account": "a@e", "fetched": now, "limits": [{"name": "Weekly", "used": 80, "resets": null}]}));
        let (provider, _) = row("Codex", p, &Ok(("a@e".into(), log.clone(), None)), &legacy, now).unwrap();
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 80, "resets": null}]));
        // …but a blank label against a legacy entry cannot be verified: keep the live error
        // instead of that folder's session-log numbers, which may belong to the previous login
        let unverified = vec![json!({"name": "Weekly", "used": 40, "resets": null, "live_error": "timed out"})];
        let (provider, _) = row("Codex", p, &Ok((String::new(), unverified.clone(), None)), &legacy, now).unwrap();
        assert_eq!(provider["limits"], json!([]));
        let (direct, _) = row("Codex", p, &Err(Err::Other("timed out".into())), &legacy, now).unwrap();
        assert_eq!(direct["limits"], json!([]));
        assert_eq!(provider["error"], "timed out");
        assert_ne!(provider["limits"], json!([{"name": "Weekly", "used": 40, "resets": null}]));
        // no account_id captured (blank id) and a blank label: a blank-label cache entry (possibly
        // another account's) must NOT match, and the log numbers stay hidden too
        auth("");
        let mut blank = Map::new();
        blank.insert(format!("Codex:{p}"), json!({"account": "", "fetched": now, "limits": [{"name": "Weekly", "used": 5, "resets": null}], "tickets": 9}));
        let (provider, update) = row("Codex", p, &Ok((String::new(), unverified, None)), &blank, now).unwrap();
        assert_eq!(provider["error"], "timed out");
        assert_ne!(provider["limits"], json!([{"name": "Weekly", "used": 40, "resets": null}]));
        assert!(update.is_none());
        // a nonempty label still matches a legacy entry even when the id is blank this run
        let (provider, _) = row("Codex", p, &Ok(("a@e".into(), log.clone(), None)), &legacy, now).unwrap();
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 80, "resets": null}]));
        // providers with no identity mechanism keep matching blank-label entries (their label is
        // legitimately empty): fx's cached ticket count survives a fallback row
        auth("acc-1"); // restore
        let mut fx_cache = Map::new();
        fx_cache.insert("fx:/h/.fx".to_string(), json!({"account": "", "fetched": now, "limits": [{"name": "X", "used": 3, "resets": null}], "tickets": 4}));
        let (provider, _) = row("fx", "/h/.fx", &Ok((String::new(), log.clone(), None)), &fx_cache, now).unwrap();
        assert_eq!(provider["tickets"], json!(4));
        // an error row copies the cache entry but never leaks the cache-only id into the output
        auth("acc-1");
        let (provider, update) = row("Codex", p, &Err(Err::Other("HTTP Error 429: Too Many Requests".into())), &cache, now).unwrap();
        assert!(provider.get("id").is_none(), "no account identity in widget/tray output, error rows included");
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 97, "resets": null}]));
        assert_eq!(provider["error"], "HTTP Error 429: Too Many Requests");
        assert!(update.is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn error_row_reads_cache_and_writes_nothing() {
        let mut cache = Map::new();
        cache.insert(
            "Claude:/h/.claude".to_string(),
            json!({"account": "a@e", "fetched": 5, "limits": [{"name": "Weekly", "used": 10, "resets": null}], "tickets": 0}),
        );
        let (provider, update) =
            row("Claude", "/h/.claude", &Err(Err::Other("HTTP Error 429: Too Many Requests".into())), &cache, 0.0).unwrap();
        assert_eq!(provider["error"], "HTTP Error 429: Too Many Requests");
        // the cached entry predates `window`: the fixed weekly window is backfilled, so the marker survives
        assert_eq!(provider["limits"], json!([{"name": "Weekly", "used": 10, "resets": null, "window": 604800}]));
        assert!(update.is_none());
        // no cache entry: the default empty row, still nothing written
        let (provider, update) = row("Claude", "/h/.claude", &Err(Err::Other("boom".into())), &Map::new(), 0.0).unwrap();
        assert_eq!(
            provider,
            json!({"name": "Claude", "account": "", "limits": [], "error": "unexpected value in the reply"})
        );
        assert!(update.is_none());
        // no login file: no row at all
        assert!(row("Claude", "/h/.claude", &Err(Err::NotFound), &Map::new(), 0.0).is_none());
    }

    #[test]
    fn error_text_never_quotes_reply_values() {
        // the stdout `error` (shown unblurred on the card and in the tray) is cleaned like stderr:
        // a parser message quoting a reply value must not leak it (an email or a token)
        assert_eq!(why("Grok Build", &text(&json!({"token": "xai-secret"})).unwrap_err()), "unexpected value in the reply");
        assert_eq!(why("Grok Build", &num(&json!("xai-secret")).unwrap_err()), "unexpected value in the reply");
        assert_eq!(why("Grok Build", &ts(Some(&json!(42))).unwrap_err()), "unexpected value in the reply");
        assert_eq!(why("Grok Build", &ts_str("not a date user@example.com").unwrap_err()), "unexpected value in the reply");
        assert_eq!(why("fx", &Err::Other("[credits] error: gateway said token xai-secret".into())), "unexpected value in the reply");
        // affixes are not trusted either: a raw message merely ending with " timed out" or starting
        // with a safe-looking prefix is still cleaned (CodeRabbit regression case)
        assert_eq!(why("fx", &Err::Other("request using sk-demo-secret timed out".into())), "unexpected value in the reply");
        assert_eq!(why("Codex", &Err::Other("updates after next evil use".into())), "unexpected value in the reply");
        assert_eq!(clean_other("request using sk-demo-secret timed out"), "unexpected value in the reply");
        // a serde type error quotes the value it rejected ("invalid type: string \"xai-secret\"…")
        assert_eq!(why("fx", &Err::from(serde_json::from_str::<u32>("\"xai-secret\"").unwrap_err())), "unexpected value in the reply");
        // known-safe messages pass through unchanged
        for m in [
            "HTTP Error 429: Too Many Requests",
            "updates after next codex use",
            "fx timed out",
            "fx CLI not found",
            "fx credits failed",
            "no data returned by gateway",
            "crashed while reading the reply",
            "Antigravity CLI didn't answer",
            "Antigravity sent no quota numbers",
            "output too large",
        ] {
            assert_eq!(why("Codex", &Err::Other(m.into())), m, "{m}");
            assert_eq!(diag(&Err::Other(m.into())), m, "{m}");
        }
        assert_eq!(diag(&num(&json!({"email": "a@b.c"})).unwrap_err()), "unexpected value in the reply");
    }

    // ---- the new providers' parsers ----

    #[test]
    fn reset_secs_variants() {
        assert_eq!(reset_secs(Some(&json!(1798761600.0))), Some(1798761600.0));
        assert_eq!(reset_secs(Some(&json!(1798761600000i64))), Some(1798761600.0)); // milliseconds
        assert_eq!(reset_secs(Some(&json!("2026-12-23T00:00:00Z"))), Some(t("2026-12-23T00:00:00Z")));
        // quoted timestamps: epoch milliseconds (seen from the Cursor dashboard) and epoch seconds
        assert_eq!(reset_secs(Some(&json!("1797101973000"))), Some(1797101973.0));
        assert_eq!(reset_secs(Some(&json!("1798761600"))), Some(1798761600.0));
        assert_eq!(reset_secs(Some(&json!(null))), None);
        assert_eq!(reset_secs(None), None);
        assert_eq!(reset_secs(Some(&json!(true))), None);
        assert_eq!(reset_secs(Some(&json!({}))), None);
        assert_eq!(reset_secs(Some(&json!("garbage"))), None);
        // a quoted Cursor cycle end flows through to resets + window
        let quoted = json!({"billingCycleStart": "1796497173000", "billingCycleEnd": "1797101973000", "planUsage": {"totalPercentUsed": 42}});
        assert_eq!(cursor_limits(&quoted).unwrap()[0]["window"], json!(604800));
        assert_eq!(cursor_limits(&quoted).unwrap()[0]["resets"], json!(1797101973.0));
    }

    #[test]
    fn fx_credits() {
        assert_eq!(
            fx_limits("[credits] balance=4.717307997\n[credits] used=0.282692003\n").unwrap(),
            vec![json!({"name": "Credits", "used": 5.7, "resets": null, "value": "$4.72 left"})]
        );
        assert_eq!(fx_limits("[credits] balance=1.0\n"), Err(Err::Missing("used".into())));
        assert_eq!(fx_limits(""), Err(Err::Missing("balance".into())));
    }

    #[test]
    fn kiro_login_errors_name_only_the_field() {
        let mut login = json!({"access_token": "made-up"});
        assert_eq!(kiro_login(&login), Err(Err::LoginField("expires_at")));
        login["expires_at"] = json!("9999-12-31T23:59:59Z");
        let e = kiro_login(&login).unwrap_err();
        assert_eq!(why("Kiro", &e), "missing or invalid profile_arn in saved login");
        login["profile_arn"] = json!("profile");
        login["access_token"] = json!({"unexpected": "private"});
        assert_eq!(diag(&kiro_login(&login).unwrap_err()), "missing or invalid access_token in saved login");
        login["expires_at"] = json!("2000-01-01T00:00:00Z");
        assert_eq!(kiro_login(&login), Err(Err::Other("updates after next kiro-cli use".into())));
    }

    #[test]
    fn kiro_usage_limits() {
        let now = utc(2026, 12, 9, 12, 0);
        // Dec 1st to Jan 1st: the calendar month containing `now`, up to the reset
        let window = json!((utc(2027, 1, 1, 0, 0) - utc(2026, 12, 1, 0, 0)) as i64);
        let base = json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 0, "currentUsageWithPrecision": 12.5,
            "usageLimit": 50, "usageLimitWithPrecision": 50.0, "nextDateReset": 1.7987616E+9, "freeTrialInfo": null}]});
        assert_eq!(
            kiro_limits(&base, now).unwrap(),
            vec![json!({"name": "Credits", "used": 25.0, "resets": 1798761600.0, "value": "12.5/50", "window": window})]
        );
        let mut trial = base.clone();
        trial["usageBreakdownList"][0]["freeTrialInfo"] =
            json!({"freeTrialStatus": "ACTIVE", "currentUsageWithPrecision": 1.0, "usageLimitWithPrecision": 500.0, "freeTrialExpiry": 1.7990000E+9});
        assert_eq!(
            kiro_limits(&trial, now).unwrap(),
            vec![
                json!({"name": "Credits", "used": 25.0, "resets": 1798761600.0, "value": "12.5/50", "window": window}),
                json!({"name": "Trial credits", "used": 0.2, "resets": null, "value": "1/500"}), // expiry isn't a reset: no window
            ]
        );
        trial["usageBreakdownList"][0]["freeTrialInfo"]["freeTrialStatus"] = json!("EXPIRED");
        assert_eq!(kiro_limits(&trial, now).unwrap().len(), 1);
        assert_eq!(kiro_limits(&json!({}), now), Err(Err::Missing("usageBreakdownList".into())));
        assert_eq!(kiro_limits(&json!({"usageBreakdownList": []}), now).unwrap(), Vec::<Value>::new());
    }

    #[test]
    fn opencode_usage() {
        let data = json!({"usage": {
            "rolling": {"status": "ok", "percent": 12, "resetsAt": "2026-12-02T05:00:00Z"},
            "weekly": {"status": "rate-limited", "percent": 97, "resetsAt": 1798000000000i64},
            "monthly": {"status": "ok", "percent": 3.5, "resetsAt": 1798761600}
        }});
        assert_eq!(
            opencode_limits(&data).unwrap(),
            vec![
                json!({"name": "5h", "used": 12, "resets": t("2026-12-02T05:00:00Z")}),
                json!({"name": "Weekly", "used": 100, "resets": 1798000000.0}),
                json!({"name": "Monthly", "used": 3.5, "resets": 1798761600.0}),
            ]
        );
        assert_eq!(opencode_limits(&json!({})), Err(Err::Missing("usage".into())));
        assert_eq!(opencode_limits(&json!({"usage": null})), Err(Err::Missing("usage".into())));
        assert_eq!(opencode_limits(&json!({"usage": []})), Err(Err::Missing("usage".into())));
        assert_eq!(
            opencode_login(&json!({"type": "oauth", "access": "tok-a", "metadata": {"orgID": "org-1"}})).unwrap(),
            ("tok-a".to_string(), Some("org-1".to_string()))
        );
        assert_eq!(opencode_login(&json!({"key": "tok-k"})).unwrap(), ("tok-k".to_string(), None));
        assert_eq!(opencode_login(&json!({})), Err(Err::Missing("key".into())));
    }

    #[test]
    fn nous_portal() {
        let free = json!({"subscription": {"plan": "Free", "monthly_credits": 0, "current_period_end": "2026-12-20T08:29:41.000Z", "credits_remaining": 0},
            "purchased_credits_remaining": 0});
        assert_eq!(
            nous_limits(&free).unwrap(),
            vec![json!({"name": "Credits", "used": 100, "resets": null, "value": "$0.00 left", "extra": true})]
        );
        let paid = json!({"subscription": {"monthly_credits": 20, "credits_remaining": 5, "current_period_end": "2026-12-20T08:29:41Z"},
            "purchased_credits_remaining": 0});
        assert_eq!(
            nous_limits(&paid).unwrap(),
            vec![json!({"name": "Credits", "used": 75.0, "resets": t("2026-12-20T08:29:41Z"), "value": "$5.00 left", "extra": true})]
        );
        let gauges = json!({"usage_window": {"gauges": [
            {"id": "day", "scope": "all", "label": "Daily", "used_bp": 2500, "resets_at_ms": 1798761600000i64},
            {"id": "week", "scope": "top_tier", "label": "Weekly top tier", "used_bp": 10000},
            {"id": "bad", "label": "Bad"}
        ]}, "subscription": {}});
        assert_eq!(
            nous_limits(&gauges).unwrap(),
            vec![
                json!({"name": "Daily", "used": 25.0, "resets": 1798761600.0}),
                json!({"name": "Weekly top tier", "used": 100.0, "resets": null, "extra": true}),
            ]
        );
        assert_eq!(nous_limits(&json!({})), Err(Err::Missing("subscription".into())));
    }

    #[test]
    fn sqlite_rows_in_order() {
        let d = tmp("sqlite");
        let db = d.join("t.db");
        let c = rusqlite::Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE c (v TEXT, t INTEGER); INSERT INTO c VALUES ('old', 1), ('new', 2);").unwrap();
        drop(c);
        let sql = "SELECT v FROM c ORDER BY t DESC";
        let p = db.to_str().unwrap();
        assert_eq!(sqlite_texts(p, sql).unwrap(), vec!["new", "old"]);
        assert_eq!(sqlite_text(p, sql).unwrap().as_deref(), Some("new"));
        assert_eq!(sqlite_text(p, "SELECT v FROM c WHERE t > 9").unwrap(), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn mistral_budget_limits() {
        // the Mistral card is exactly the two money bars — no plan line
        let now = utc(2026, 11, 15, 12, 0);
        let dec1 = utc(2026, 12, 1, 0, 0);
        // shape from Mistral's public OpenAPI spec (GetBudgetResponse / BudgetDetail); the numbers are
        // the billing page's "Included Vibe usage €28.95 of €255" and "Included API usage €0.02 of €25.5"
        let budget = json!({
            "vibe_budget": {"usage_percentage": 11.3529411765, "initial_budget": 255.0, "currency": "EUR", "reset_at": "2026-12-01T00:00:00Z", "payg_enabled": false},
            "api_budget": {"usage_percentage": 0.0784313725, "initial_budget": 25.5, "currency": "EUR", "reset_at": "2026-12-01T00:00:00Z", "payg_enabled": true}
        });
        assert_eq!(
            mistral_limits(&budget, now).unwrap(),
            vec![
                json!({"name": "Vibe", "used": 11.4, "resets": dec1, "value": "€28.95/€255", "window": 2592000}),
                json!({"name": "API", "used": 0.1, "resets": dec1, "value": "€0.02/€25.5", "window": 2592000}),
            ]
        );
        // no reset_at: the monthly period still resets on the next 1st (UTC), across a year boundary;
        // an offset timestamp is read with its offset
        let no_reset = json!({
            "vibe_budget": {"usage_percentage": 50.0, "initial_budget": 10.0, "currency": "USD"},
            "api_budget": {"usage_percentage": 25.0, "initial_budget": 20.0, "currency": "USD", "reset_at": "2027-01-01T00:00:00+01:00"}
        });
        assert_eq!(
            mistral_limits(&no_reset, utc(2026, 12, 31, 23, 59)).unwrap(),
            vec![
                json!({"name": "Vibe", "used": 50.0, "resets": utc(2027, 1, 1, 0, 0), "value": "$5.00/$10", "window": 2678400}), // Dec 1st to Jan 1st
                json!({"name": "API", "used": 25.0, "resets": utc(2026, 12, 31, 23, 0), "value": "$5.00/$20", "window": 2674800}), // Dec 1st to the offset reset
            ]
        );
        // currency null or budget 0: no money could be derived — unknown, never 0% used
        let unknown = json!({
            "vibe_budget": {"usage_percentage": 0.0, "initial_budget": 0.0, "currency": null, "reset_at": "2026-12-01T00:00:00Z"},
            "api_budget": {"usage_percentage": 3.0, "initial_budget": 100.0, "currency": null}
        });
        assert_eq!(
            mistral_limits(&unknown, now).unwrap(),
            vec![
                json!({"name": "Vibe", "used": null, "resets": dec1, "value": "no budget", "window": 2592000}),
                json!({"name": "API", "used": null, "resets": dec1, "value": "no budget", "window": 2592000}),
            ]
        );
        // a null budget object is skipped; both null is an empty row ("no active plan" in the widget)
        assert_eq!(mistral_limits(&json!({"vibe_budget": null, "api_budget": null}), now).unwrap(), Vec::<Value>::new());
        // a missing budget key is a changed page, not an empty row
        assert_eq!(mistral_limits(&json!({}), now), Err(Err::Missing("vibe_budget".into())));
        let no_api = json!({"vibe_budget": {"usage_percentage": 1.0, "initial_budget": 5.0, "currency": "EUR", "reset_at": "2026-12-01T00:00:00Z"}});
        assert_eq!(mistral_limits(&no_api, now), Err(Err::Missing("api_budget".into())));
        // an unknown currency keeps its code
        let chf = json!({"vibe_budget": {"usage_percentage": 50.0, "initial_budget": 10.0, "currency": "CHF", "reset_at": "2026-12-01T00:00:00Z"}, "api_budget": null});
        assert_eq!(mistral_limits(&chf, now).unwrap()[0]["value"], "CHF 5.00/CHF 10");
        assert_eq!(currency_symbol("JPY"), "¥");
        // both sides of the 1st 00:00 UTC boundary (mistral() passes a `now` read right after the
        // budget reply): just before midnight the fallback is the coming 1st (the no_reset case
        // above), at/after midnight it is the FOLLOWING 1st, so refill_passed (later now) keeps the
        // fresh measurement instead of zeroing it
        let jan1 = json!({"vibe_budget": {"usage_percentage": 10.0, "initial_budget": 100.0, "currency": "EUR"}, "api_budget": null});
        assert_eq!(mistral_limits(&jan1, utc(2026, 12, 31, 23, 59)).unwrap()[0]["resets"], utc(2027, 1, 1, 0, 0));
        assert_eq!(mistral_limits(&jan1, utc(2027, 1, 1, 0, 0)).unwrap()[0]["resets"], utc(2027, 2, 1, 0, 0));
    }

    #[test]
    fn dotenv_value_parsing() {
        let c = "# comment\n\nexport MISTRAL_API_KEY=abc123\nOTHER='x y' # note\nQUOTED=\"v # kept\"\nSPACED = spaced\nEMPTY=\nNOEQ\n";
        assert_eq!(dotenv_value(c, "MISTRAL_API_KEY").as_deref(), Some("abc123"));
        assert_eq!(dotenv_value(c, "OTHER").as_deref(), Some("x y"));
        assert_eq!(dotenv_value(c, "QUOTED").as_deref(), Some("v # kept"));
        assert_eq!(dotenv_value(c, "SPACED").as_deref(), Some("spaced"));
        assert_eq!(dotenv_value(c, "EMPTY"), None);
        assert_eq!(dotenv_value(c, "NOPE"), None);
        // a comment starts at any whitespace before '#', not only a space; a '#' inside a value stays
        let c2 = "TABBED=abc123\t# note\nHASH=abc#def\nONLYCOMMENT=# note\n";
        assert_eq!(dotenv_value(c2, "TABBED").as_deref(), Some("abc123"));
        assert_eq!(dotenv_value(c2, "HASH").as_deref(), Some("abc#def"));
        assert_eq!(dotenv_value(c2, "ONLYCOMMENT"), None);
    }

    #[test]
    fn hermes_auth_path_honors_hermes_home() {
        // no other test reads HERMES_HOME; save and restore around the change
        let saved = env::var_os("HERMES_HOME");
        env::set_var("HERMES_HOME", "/tmp/hermes-home");
        assert_eq!(hermes_auth_path(), "/tmp/hermes-home/auth.json");
        env::remove_var("HERMES_HOME");
        #[cfg(not(windows))]
        assert_eq!(hermes_auth_path(), format!("{}/.hermes/auth.json", home()));
        match saved {
            Some(v) => env::set_var("HERMES_HOME", v),
            None => env::remove_var("HERMES_HOME"),
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn kiro_db_defaults_to_local_share() {
        assert_eq!(kiro_dbs(), vec![format!("{}/.local/share/kiro-cli/data.sqlite3", home())]);
    }

    #[test]
    #[cfg(windows)]
    fn kiro_dbs_prefer_local_app_data() {
        // no other test reads these; save and restore around the change
        let saved_la = env::var_os("LOCALAPPDATA");
        let saved_ad = env::var_os("APPDATA");
        env::set_var("LOCALAPPDATA", r"C:\Users\u\AppData\Local");
        env::set_var("APPDATA", r"C:\Users\u\AppData\Roaming");
        assert_eq!(
            kiro_dbs(),
            vec![
                r"C:\Users\u\AppData\Local\Kiro-Cli\data.sqlite3".to_string(),
                r"C:\Users\u\AppData\Roaming\kiro-cli\data.sqlite3".to_string(),
            ]
        );
        env::remove_var("LOCALAPPDATA");
        assert_eq!(kiro_dbs(), vec![r"C:\Users\u\AppData\Roaming\kiro-cli\data.sqlite3".to_string()]);
        match saved_la {
            Some(v) => env::set_var("LOCALAPPDATA", v),
            None => env::remove_var("LOCALAPPDATA"),
        }
        match saved_ad {
            Some(v) => env::set_var("APPDATA", v),
            None => env::remove_var("APPDATA"),
        }
    }

    #[test]
    #[cfg(windows)]
    fn taskkill_runs_by_full_system_path() {
        // read-only: cmd_run_on_windows calls taskkill in parallel, so SystemRoot stays as it is
        let root = env::var("SystemRoot").expect("SystemRoot is set on Windows");
        let exe = taskkill_exe();
        assert_eq!(exe, format!(r"{root}\System32\taskkill.exe"));
        assert!(Path::new(&exe).is_file(), "taskkill.exe not found");
    }

    #[test]
    #[cfg(unix)]
    fn cmd_stdout_reads_past_the_pipe_buffer() {
        let (out, ok) = cmd_stdout_status("sh", &["-c", "printf hi"]).unwrap();
        assert!(ok);
        assert_eq!(out, "hi");
        let (out, ok) = cmd_stdout_status("sh", &["-c", "printf hi; exit 1"]).unwrap();
        assert!(!ok);
        assert_eq!(out, "hi");
        assert_eq!(cmd_stdout_status("leftovers-no-such-bin", &[]), Err(Err::NotFound));
        // 80 KiB is past a 64 KiB pipe. Reading only after exit used to hit the 10 s cap and drop it.
        let (out, ok) = cmd_stdout_status("sh", &["-c", "head -c 81920 /dev/zero"]).unwrap();
        assert!(ok);
        assert_eq!(out.len(), 81920);
    }

    #[test]
    #[cfg(unix)]
    fn cmd_stdout_timeout_does_not_wait_on_a_grandchild() {
        // `wait` keeps the shell alive, and the background sleep holds its stdout. Killing only
        // the shell used to leave the reader blocked until that sleep exited.
        let start = Instant::now();
        let err = cmd_run("sh", &["-c", "sleep 120 & wait"], Duration::from_millis(400)).unwrap_err();
        let elapsed = start.elapsed();
        assert_eq!(err, Err::Other("sh timed out".into()));
        assert!(elapsed < Duration::from_secs(3), "timeout waited on the grandchild: {elapsed:?}");
        assert!(elapsed >= Duration::from_millis(300), "returned before the cap: {elapsed:?}");
    }

    #[test]
    #[cfg(unix)]
    fn cmd_stdout_flood_stops_at_the_output_cap() {
        // `yes` never stops writing, so reads never hit WouldBlock; the cap must end it, not the deadline.
        let start = Instant::now();
        assert_eq!(cmd_run("yes", &[], Duration::from_secs(5)), Err(Err::Other("output too large".into())));
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    }

    #[test]
    #[cfg(unix)]
    fn cmd_stdout_cap_and_deadline_hold_on_every_path() {
        // the shell exits at once and `yes` keeps the pipe: the drain must still report the cap
        assert_eq!(cmd_run("sh", &["-c", "yes & exit 0"], Duration::from_secs(5)), Err(Err::Other("output too large".into())));
        // a stream that is always readable, but too slow to reach the cap, still stops at the deadline
        struct Trickle;
        impl Read for Trickle {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                buf[0] = b'y';
                Ok(1)
            }
        }
        let (mut out, mut buf) = (Vec::new(), [0u8; 16]);
        let start = Instant::now();
        assert!(!read_ready(&mut Trickle, &mut out, &mut buf, start + Duration::from_millis(50)).unwrap());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[cfg(windows)]
    #[test]
    fn cmd_run_on_windows() {
        assert_eq!(cmd_stdout_status("leftovers-no-such-bin", &[]), Err(Err::NotFound));
        let (out, ok) = cmd_stdout_status("cmd", &["/C", "echo", "hi"]).unwrap();
        assert!(ok);
        assert_eq!(out.trim(), "hi");
        let (_, ok) = cmd_stdout_status("cmd", &["/C", "exit", "1"]).unwrap();
        assert!(!ok);
        // `ping` is a grandchild holding the pipe: the timeout must kill the tree, not wait for it.
        // 127.0.0.7 marks this test's ping, so another ping on the machine can't fool the probe,
        // and -n 100000 means it can never exit on its own inside the test window.
        let pings = || -> Option<usize> {
            let script = "@(Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'PING.EXE' -and $_.CommandLine -like '*127.0.0.7*' }).Count";
            let (out, ok) = cmd_stdout_status("powershell", &["-NoProfile", "-Command", script]).ok()?;
            // a loaded runner fails the probe transiently; poll again instead of panicking
            if !ok {
                return None;
            }
            out.trim().parse().ok()
        };
        // Poll with generous deadlines: one PowerShell+CIM probe can take seconds on a loaded runner.
        let until = |want: usize, secs: u64| {
            let end = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < end {
                if pings() == Some(want) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            pings() == Some(want)
        };
        let run = std::thread::spawn(|| {
            let start = Instant::now();
            (cmd_run("cmd", &["/C", "ping", "-n", "100000", "127.0.0.7"], Duration::from_secs(10)), start.elapsed())
        });
        let started = until(1, 20);
        let (res, elapsed) = run.join().unwrap();
        // the cap itself is readiness evidence: cmd only outlives the deadline while the ping holds
        // the pipe, so a probe slower than the cap can miss the process after the kill
        assert!(started || elapsed >= Duration::from_secs(10), "the grandchild never started");
        assert_eq!(res.unwrap_err(), Err::Other("cmd timed out".into()));
        assert!(elapsed < Duration::from_secs(20), "{elapsed:?}"); // the 10 s cap plus kill overhead, never the grandchild's run
        let gone = until(0, 30);
        if !gone {
            // independent cleanup: a regressed tree kill must not leak the marked ping on the runner
            let _ = cmd_stdout_status("powershell", &["-NoProfile", "-Command",
                "Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'PING.EXE' -and $_.CommandLine -like '*127.0.0.7*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"]);
        }
        assert!(gone, "the grandchild survived the timeout");
    }

    #[test]
    fn exe_names() {
        assert_eq!(exe("agy"), if cfg!(windows) { "agy.exe" } else { "agy" });
        let d = tmp("exe");
        let f = d.join("tool");
        fs::write(&f, "").unwrap();
        // a plain file is runnable on Windows only; Unix wants the exec bit
        assert_eq!(is_exec(&f), cfg!(windows));
        assert!(!is_exec(&d.join("missing")));
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn normpath_takes_backslashes_on_windows() {
        assert_eq!(normpath(r"C:\Users\u\.claude"), normpath("C:/Users/u/.claude/"));
        assert_eq!(normpath(r"\\srv\share\x"), "//srv/share/x");
        assert_eq!(normpath(r"C:\Users\u\.codex"), "C:/Users/u/.codex");
        assert_eq!(normpath(r"C:\Users\..\..\.codex"), "C:/.codex");
    }

    #[test]
    fn opencode_row_errors_do_not_hide_a_later_login() {
        let weekly = vec![json!({"name": "Weekly", "used": 1, "resets": null})];
        let mut expired = false;
        let mut failed = None;
        assert!(opencode_step(OpencodeRow::Failed(Err::Other("HTTP Error 500: Internal Server Error".into())), &mut expired, &mut failed).is_none());
        assert_eq!(opencode_step(OpencodeRow::Ready(weekly.clone()), &mut expired, &mut failed), Some(weekly));

        let mut expired = false;
        let mut failed = None;
        opencode_step(OpencodeRow::NoPlan, &mut expired, &mut failed);
        opencode_step(OpencodeRow::Expired, &mut expired, &mut failed);
        assert_eq!(opencode_done(expired, failed), Err(Err::Other("updates after next opencode use".into())));
        assert_eq!(opencode_done(false, None), Err(Err::NotFound));
        // a server error is what the widget shows when nothing later succeeds, even if another row was expired
        assert_eq!(
            opencode_done(true, Some(Err::Other("HTTP Error 500: Internal Server Error".into()))),
            Err(Err::Other("HTTP Error 500: Internal Server Error".into()))
        );
    }

    #[test]
    #[cfg(unix)]
    fn fx_reports_cli_failure() {
        assert_eq!(
            fx_limits("[credits] error: failed to fetch credits from gateway\n"),
            Err(Err::Other("fx credits failed".into()))
        );
        assert_eq!(
            fx_limits("[credits] no data returned by gateway\n"),
            Err(Err::Other("no data returned by gateway".into()))
        );
        // regression: a token-bearing gateway message that merely ends with " timed out" must not
        // survive into what why() shows on the card — the raw `error:` text never becomes the error
        let e: Err = fx_limits("[credits] error: request using sk-demo-secret timed out\n").unwrap_err();
        assert_eq!(e, Err::Other("fx credits failed".into()));
        assert_eq!(why("fx", &e), "fx credits failed");
        assert!(!why("fx", &e).contains("sk-demo-secret"));
        // numbers still win when an error line is printed next to them
        assert!(fx_limits("[credits] error: boom\n[credits] balance=1\n[credits] used=0\n").is_ok());

        let d = tmp("fxfail");
        let auth = d.join("auth.json");
        let prog = d.join("fx");
        fs::write(&auth, "{}").unwrap();
        fs::write(&prog, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&prog, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            fx_with(auth.to_str().unwrap(), prog.to_str().unwrap()),
            Err(Err::Other("fx credits failed".into()))
        );
        fs::write(&prog, "#!/bin/sh\nprintf '[credits] balance=1\\n[credits] used=1\\n'\nexit 1\n").unwrap();
        let got = fx_with(auth.to_str().unwrap(), prog.to_str().unwrap());
        assert!(got.is_ok(), "{got:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_merge_keeps_other_keys_and_blocks() {
        let d = tmp("merge");
        let path = d.join("leftovers.json");
        let path = path.to_str().unwrap();
        let mut initial = Map::new();
        initial.insert("A".into(), json!(1));
        initial.insert("C".into(), json!({"limits": [1], "tickets": 7}));
        initial.insert("D".into(), json!({"account": "b@e", "tickets": 5}));
        initial.insert("Grok:/h".into(), json!({"account": "old"}));
        cache_write(path, &initial).unwrap();
        let mut updates = Map::new();
        updates.insert("B".into(), json!(2));
        updates.insert("C".into(), json!({"limits": []}));
        updates.insert("D".into(), json!({"account": "a@e"}));
        cache_merge(path, &updates);
        let cache = cache_read(path);
        assert_eq!(cache["A"], json!(1));
        assert_eq!(cache["B"], json!(2));
        // an update without tickets keeps the stored count
        assert_eq!(cache["C"], json!({"limits": [], "tickets": 7}));
        // ...but never another account's
        assert_eq!(cache["D"], json!({"account": "a@e"}));
        assert!(cache.get("Grok:/h").is_none());
        assert_eq!(cache["Grok Build:/h"]["account"], "old");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(format!("{path}.lock")).unwrap().permissions()) & 0o777, 0o600);

        let hold = cache_lock(path).unwrap();
        hold.lock().unwrap();
        let second = cache_lock(path).unwrap();
        assert!(matches!(second.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        // a held lock skips the write (after ~2 s) instead of blocking forever
        cache_merge(path, &Map::from_iter([("E".to_string(), json!(3))]));
        assert!(cache_read(path).get("E").is_none());
        hold.unlock().unwrap();
        let _ = fs::remove_dir_all(&d);
    }

    // ---- audit r3: odd replies — missing fields, null, quoted numbers, out-of-range percents, empty lists ----

    #[test]
    fn claude_odd_usage_shapes() {
        let now = utc(2026, 11, 10, 0, 0);
        let session = |used: Value, resets_at: Value| {
            claude_parse(
                &json!({"five_hour": {"utilization": used, "resets_at": resets_at}}),
                now,
            )
            .unwrap()
            .0
        };
        // a null utilization is no measurement (the bar reads "?"): not 0, not 100% used, not a missing key
        assert_eq!(
            session(json!(null), json!(null)),
            vec![json!({"name": "Session", "used": null, "resets": null, "window": 18000})]
        );
        // a quoted number is no number either: it stays a string, which the widget and the tray show as unknown
        assert_eq!(session(json!("12"), json!(null))[0]["used"], json!("12"));
        // out-of-range percents pass the parser unchanged; row() clamps them (out_of_range_percents_clamp_in_every_row)
        assert_eq!(session(json!(150), json!(null))[0]["used"], json!(150));
        assert_eq!(session(json!(-5), json!(null))[0]["used"], json!(-5));
        // an empty reset string is no reset; anything else that isn't an ISO string fails the whole
        // reply (the cached numbers stay), like any changed page
        assert_eq!(session(json!(1), json!(""))[0]["resets"], Value::Null);
        for resets_at in [json!(1797000000), json!("soon"), json!(true), json!([])] {
            let bad = claude_parse(
                &json!({"five_hour": {"utilization": 1, "resets_at": resets_at}}),
                now,
            )
            .is_err();
            assert!(bad, "{resets_at}");
        }
        // an empty window object counts as absent, like a null one
        let (limits, _) = claude_parse(
            &json!({"five_hour": {}, "seven_day": {"utilization": 3, "resets_at": null}}),
            now,
        )
        .unwrap();
        assert_eq!(
            limits
                .iter()
                .map(|l| l["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["Weekly"]
        );
        // no window at all is a successful empty row: "no active plan"
        assert_eq!(
            claude_parse(&json!({}), now).unwrap(),
            (Vec::<Value>::new(), 0)
        );
        assert_eq!(
            claude_parse(
                &json!({"five_hour": null, "seven_day": null, "limits": []}),
                now
            )
            .unwrap(),
            (Vec::<Value>::new(), 0)
        );
    }

    #[test]
    fn claude_limits_list_odd_entries() {
        let now = utc(2026, 11, 10, 0, 0);
        let data = json!({"limits": [
            null, "junk", 5,
            {"kind": "weekly_scoped", "group": "weekly", "percent": "19", "scope": {"model": {"display_name": "Quoted"}}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 7, "scope": {}},
            {"kind": "daily_scoped", "group": "daily", "percent": 8, "scope": {"model": {"id": "no display name"}}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 9, "scope": {"surface": {"display_name": ""}}},
            {"kind": "monthly_scoped", "group": "monthly", "percent": 10, "resets_at": 1797000000},
            {"kind": "promo", "percent": 150, "resets_at": "2026-12-01T00:00:00Z"},
            {"kind": "session", "group": "session", "percent": 70, "scope": {"model": {"display_name": "Scoped"}}},
            {"kind": "weekly_all", "percent": 52},
            {"kind": "", "percent": 1},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 11, "scope": {"model": {"display_name": "Fable"}}},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 12, "scope": {"model": {"display_name": "Fable"}}}
        ]});
        let (limits, _) = claude_parse(&data, now).unwrap();
        assert_eq!(
            limits,
            vec![
                // an empty scope reads as the kind in words; so does a scope without a display name
                json!({"name": "Weekly scoped", "used": 7, "resets": null, "extra": true}),
                json!({"name": "Daily scoped", "used": 8, "resets": null, "extra": true}),
                // an empty display name leaves the group alone; a reset that isn't an ISO string is no reset;
                // a percent over 100 passes through (row() clamps it)
                json!({"name": "Weekly", "used": 9, "resets": null, "extra": true}),
                json!({"name": "Monthly scoped", "used": 10, "resets": null, "extra": true}),
                json!({"name": "Promo", "used": 150, "resets": t("2026-12-01T00:00:00Z"), "extra": true}),
                json!({"name": "Weekly Fable", "used": 11, "resets": null, "extra": true}), // the second Fable entry is a duplicate
            ]
        );
    }

    #[test]
    fn claude_grants_odd_shapes() {
        let now = utc(2026, 11, 10, 0, 0);
        let tickets = |cedar: Value| claude_parse(&json!({"cedar_ember": cedar}), now).unwrap().1;
        assert_eq!(tickets(json!(null)), 0);
        assert_eq!(tickets(json!({})), 0); // no `eligible`: nothing counts
                                           // a grants list that is missing, null or not a list counts nothing, like entries that aren't objects
        for grants in [Value::Null, json!("two"), json!({}), json!([null, 5, "x"])] {
            assert_eq!(
                tickets(json!({"eligible": true, "grants": grants})),
                0,
                "{grants}"
            );
        }
        // a usable grant without a count adds nothing; a quoted count is not a number
        let counted = json!({"eligible": true, "grants": [
            {"usable_now": true},
            {"usable_now": true, "resets_left": "3"},
            {"usable_now": true, "resets_left": 2},
            {"usable_now": true, "resets_left": 1, "ends_at": ""}
        ]});
        assert_eq!(tickets(counted), 3);
        // eligibility gates everything, and an empty `cedar_ember` is no block at all
        assert_eq!(
            tickets(json!({"eligible": false, "grants": [{"usable_now": true, "resets_left": 4}]})),
            0
        );
        assert_eq!(tickets(json!({})), 0);
    }

    #[test]
    fn codex_odd_usage_shapes() {
        let window = |w: Value| {
            codex_wham(&json!({"rate_limit": {"primary_window": w}}))
                .unwrap()
                .0
        };
        // a null or quoted used_percent is no measurement: it stays as it came (the bar reads "?"), never 0
        assert_eq!(
            window(json!({"limit_window_seconds": 18000, "used_percent": null, "reset_at": 10})),
            vec![json!({"name": "Session", "used": null, "resets": 10.0, "window": 18000})]
        );
        assert_eq!(
            window(json!({"limit_window_seconds": 18000, "used_percent": "3"}))[0]["used"],
            json!("3")
        );
        // a reset that is missing or null is no reset (no countdown)
        assert_eq!(
            window(json!({"limit_window_seconds": 18000, "used_percent": 3}))[0]["resets"],
            Value::Null
        );
        // a null window is no window; a window whose length is missing or quoted is a changed page
        let null_window = codex_wham(&json!({"rate_limit": {"primary_window": null}}));
        assert_eq!(null_window, Ok((Vec::<Value>::new(), 0)));
        let length = |secs: Value| {
            codex_wham(
                &json!({"rate_limit": {"primary_window": {"limit_window_seconds": secs, "used_percent": 3}}}),
            )
        };
        assert_eq!(
            length(json!(null)),
            Err(Err::Other("expected a number, got null".into()))
        );
        assert_eq!(
            length(json!("18000")),
            Err(Err::Other("expected a number, got \"18000\"".into()))
        );
        let no_key = codex_wham(&json!({"rate_limit": {"primary_window": {"used_percent": 3}}}));
        assert_eq!(no_key, Err(Err::Missing("limit_window_seconds".into())));
        // a rate_limit that is present but empty (or null, or not an object, or all windows null) is
        // an empty row, not an error: "no active plan"; no rate_limit key at all is a changed page
        for rl in [
            json!({}),
            Value::Null,
            json!("soon"),
            json!([]),
            json!({"primary_window": null, "secondary_window": null}),
        ] {
            assert_eq!(
                codex_wham(&json!({"rate_limit": rl})),
                Ok((Vec::<Value>::new(), 0)),
                "{rl}"
            );
        }
        assert_eq!(
            codex_wham(&json!({})),
            Err(Err::Missing("rate_limit".into()))
        );
        // the ticket count: anything but a number reads as none
        let tickets = |c: Value| {
            codex_wham(&json!({"rate_limit": {"primary_window": {"limit_window_seconds": 18000, "used_percent": 3}}, "rate_limit_reset_credits": c}))
        .unwrap()
        .1
        };
        for credits in [
            Value::Null,
            json!({}),
            json!({"available_count": null}),
            json!({"available_count": "2"}),
        ] {
            assert_eq!(tickets(credits.clone()), 0, "{credits}");
        }
        assert_eq!(tickets(json!({"available_count": 2.0})), 2);
    }

    #[test]
    fn codex_session_log_skips_the_non_window_keys() {
        // shaped like a real token_count event (2026-12-11): rate_limits also carries limit_id, limit_name,
        // credits (an object) and plan_type (a string). None of them is a window.
        let line = r#"{"timestamp":"2026-12-11T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","limit_name":null,"primary":{"used_percent":5.0,"window_minutes":300,"resets_at":1797000000},"secondary":{"used_percent":12,"window_minutes":10080,"resets_at":1797300000},"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"plus"}}}"#;
        assert_eq!(
            codex_log_line(line).unwrap().unwrap(),
            vec![
                json!({"name": "Session", "used": 5.0, "resets": 1797000000.0, "window": 18000, "seen": t("2026-12-11T10:00:00Z")}),
                json!({"name": "Weekly", "used": 12, "resets": 1797300000.0, "window": 604800, "seen": t("2026-12-11T10:00:00Z")}),
            ]
        );
        // the same event once both windows went null (a login without Codex access): no bar at all, so
        // the scan reaches an older line — as it does past a null rate_limits and a half-written last line
        let none = r#"{"payload":{"rate_limits":{"limit_id":"codex","primary":null,"secondary":null,"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"free"}}}"#;
        assert_eq!(codex_log_line(none), Ok(None));
        let d = tmp("log-real");
        let day = d.join("sessions/2026/12/11");
        fs::create_dir_all(&day).unwrap();
        let content = format!("{line}\n{none}\n{{\"payload\":{{\"rate_limits\":null}}}}\n{{\"payload\":{{\"rate_limits\":{{\"primary\":{{\"used_percent\":9,\"window_min");
        fs::write(day.join("rollout-a.jsonl"), content).unwrap();
        let got = codex_logs(d.to_str().unwrap()).unwrap().unwrap();
        assert_eq!(got[0]["used"], json!(5.0));
        assert_eq!(got.len(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn grok_and_cursor_odd_shapes() {
        let weekly =
            json!({"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2026-12-18T18:59:33.334+00:00"});
        // a null percent is no measurement: the weekly bar stays, with unknown usage
        let null_used =
            grok_limits(&json!({"creditUsagePercent": null, "currentPeriod": weekly})).unwrap();
        assert_eq!(
            null_used,
            vec![
                json!({"name": "Weekly", "used": null, "resets": t("2026-12-18T18:59:33.334+00:00"), "window": 604800})
            ]
        );
        // no period at all: the bar stays, as "Credits" with no reset
        for period in [Value::Null, json!({})] {
            let credits = grok_limits(&json!({"creditUsagePercent": 40, "currentPeriod": period}));
            assert_eq!(
                credits.unwrap(),
                vec![json!({"name": "Credits", "used": 40, "resets": null})]
            );
        }
        // an end that isn't an ISO string fails the reply (the cached numbers stay)
        let epoch_end = grok_limits(
            &json!({"creditUsagePercent": 40, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": 1797000000000i64}}),
        );
        assert!(epoch_end.is_err());
        // the Cursor dashboard: no percent at all is a changed page, never 0%
        let cycle =
            json!({"billingCycleStart": 1796497173000i64, "billingCycleEnd": 1797101973000i64});
        let mut null_plan = cycle.clone();
        null_plan["planUsage"] = Value::Null;
        // a present-but-null planUsage is the same changed page as a planUsage without a percent
        assert_eq!(
            cursor_limits(&null_plan),
            Err(Err::Missing("planUsage percent".into()))
        );
        for usage in [
            json!({"totalPercentUsed": null, "autoPercentUsed": null}),
            json!({"totalPercentUsed": "42"}),
            json!({}),
        ] {
            let mut data = cycle.clone();
            data["planUsage"] = usage;
            assert_eq!(
                cursor_limits(&data),
                Err(Err::Missing("planUsage percent".into())),
                "{data}"
            );
        }
    }

    #[test]
    fn antigravity_cli_odd_replies() {
        let group = |buckets: &str| {
            format!(
                r#"{{"status":"SUCCESS","command":{{"data":{{"groups":[{{"name":"Gemini Models","buckets":[{buckets}]}}]}}}}}}"#
            )
        };
        // a fraction outside 0..1 is more than full / less than empty: passed through, row() clamps it
        assert_eq!(
            antigravity_cli_limits(&group(r#"{"window":"weekly","remaining_fraction":1.5}"#))
                .unwrap()[0]["used"],
            json!(-50.0)
        );
        assert_eq!(
            antigravity_cli_limits(&group(r#"{"window":"weekly","remaining_fraction":-0.5}"#))
                .unwrap()[0]["used"],
            json!(150.0)
        );
        // no reset time is fine (no countdown), and a null window counts as the weekly one
        let no_reset = antigravity_cli_limits(&group(r#"{"remaining_fraction":0.5}"#)).unwrap();
        assert_eq!(
            no_reset,
            vec![json!({"name": "Gemini", "used": 50.0, "resets": null, "window": 604800})]
        );
        assert_eq!(
            antigravity_cli_limits(&group(
                r#"{"window":null,"remaining_fraction":0.5,"reset_time":null}"#
            ))
            .unwrap()[0]["name"],
            json!("Gemini")
        );
        // a bucket that isn't an object is a changed reply: the caller falls back to the API
        assert!(antigravity_cli_limits(&group("null")).is_err());
        // anything but "SUCCESS" (even "success") goes to the API
        assert!(
            antigravity_cli_limits(r#"{"status":"success","command":{"data":{"groups":[]}}}"#)
                .is_err()
        );
        // a byte order mark, log lines after the JSON or no output at all are not JSON: the API is tried instead
        assert!(antigravity_cli_limits(
            "\u{feff}{\"status\":\"SUCCESS\",\"command\":{\"data\":{\"groups\":[]}}}"
        )
        .is_err());
        assert!(antigravity_cli_limits(
    "{\"status\":\"SUCCESS\",\"command\":{\"data\":{\"groups\":[]}}}\nI1211 extra log line\n"
)
.is_err());
        assert!(antigravity_cli_limits("").is_err());
    }

    #[test]
    fn openrouter_odd_shapes() {
        let now = utc(2026, 11, 6, 18, 30);
        let credits = |total: Value, spent: Value| {
            openrouter_limits(
                &json!({"total_credits": total, "total_usage": spent}),
                &json!({}),
                now,
            )
            .unwrap()
        };
        // more spent than bought: nothing left, and row() clamps the bar to full
        assert_eq!(
            credits(json!(10), json!(12)),
            vec![json!({"name": "Credits", "used": 120.0, "resets": null, "value": "$0.00 left"})]
        );
        // nothing bought: an empty wallet reads as used up, not as 0%, and stays out of the panel's pick
        assert_eq!(
            credits(json!(0), json!(0)),
            vec![json!({"name": "Credits", "used": 100, "resets": null, "value": "$0.00 left", "extra": true})]
        );
        // a key limit of 0, false or null is "no limit": no key bar
        for limit in [json!(0), json!(false), Value::Null] {
            let limits = openrouter_limits(
                &json!({"total_credits": 20, "total_usage": 4.9}),
                &json!({"limit": limit, "limit_remaining": 0}),
                now,
            )
            .unwrap();
            assert_eq!(limits.len(), 1, "{limit}");
        }
        // a quoted limit or a missing balance is a changed page, and so is a limit without the remaining amount
        let quoted = openrouter_limits(
            &json!({"total_credits": 20, "total_usage": 4.9}),
            &json!({"limit": "100", "limit_remaining": 90}),
            now,
        );
        assert_eq!(
            quoted,
            Err(Err::Other("expected a number, got \"100\"".into()))
        );
        let no_total = openrouter_limits(
            &json!({"total_credits": null, "total_usage": 1}),
            &json!({}),
            now,
        );
        assert_eq!(
            no_total,
            Err(Err::Other("expected a number, got null".into()))
        );
        let no_remaining = openrouter_limits(
            &json!({"total_credits": 20, "total_usage": 4.9}),
            &json!({"limit": 5, "usage": 2}),
            now,
        );
        assert_eq!(no_remaining, Err(Err::Missing("limit_remaining".into())));
    }

    #[test]
    fn mistral_odd_budget_shapes() {
        let now = utc(2026, 11, 15, 12, 0);
        let vibe = |b: Value| mistral_limits(&json!({"vibe_budget": b, "api_budget": null}), now);
        // a usage percentage over 100 (spending past the included budget) passes the parser; row() clamps the bar
        let over = vibe(json!({"usage_percentage": 150.0, "initial_budget": 255.0, "currency": "EUR", "reset_at": "2027-01-01T00:00:00Z"})).unwrap();
        // the window runs from the 1st of the month containing `now`: Nov 1st to Jan 1st
        assert_eq!(
            over,
            vec![
                json!({"name": "Vibe", "used": 150.0, "resets": utc(2027, 1, 1, 0, 0), "value": "€382.50/€255", "window": (utc(2027, 1, 1, 0, 0) - utc(2026, 11, 1, 0, 0)) as i64})
            ]
        );
        // a zero budget is unknown even with a currency: never 0% used
        let zero = vibe(json!({"usage_percentage": 0.0, "initial_budget": 0.0, "currency": "EUR", "reset_at": "2027-01-01T00:00:00Z"})).unwrap();
        assert_eq!(zero[0]["used"], Value::Null);
        assert_eq!(zero[0]["value"], json!("no budget"));
        // an epoch reset_at is read like an ISO one
        let epoch = vibe(json!({"usage_percentage": 1.0, "initial_budget": 5.0, "currency": "EUR", "reset_at": 1798761600})).unwrap();
        assert_eq!(epoch[0]["resets"], json!(1798761600.0));
        // a reset that already passed still measures its window from the 1st (Nov 1st to Dec 1st);
        // the printed row then reads as refilled (refill_passed)
        let past = vibe(json!({"usage_percentage": 90.0, "initial_budget": 5.0, "currency": "EUR", "reset_at": "2026-12-01T00:00:00Z"})).unwrap();
        assert_eq!(
            past[0]["window"],
            json!((utc(2026, 12, 1, 0, 0) - utc(2026, 11, 1, 0, 0)) as i64)
        );
        // a budget that isn't an object is a changed page
        for b in [json!("x"), json!([]), json!(0)] {
            assert_eq!(
                vibe(b.clone()),
                Err(Err::Missing("usage_percentage".into())),
                "{b}"
            );
        }
    }

    #[test]
    fn opencode_odd_usage_shapes() {
        let rolling = |w: Value| opencode_limits(&json!({"usage": {"rolling": w}}));
        // a null or quoted percent is no measurement: it stays as it came (the bar reads "?")
        assert_eq!(
            rolling(json!({"status": "ok", "percent": null})).unwrap(),
            vec![json!({"name": "5h", "used": null, "resets": null})]
        );
        assert_eq!(
            rolling(json!({"status": "ok", "percent": "12"})).unwrap()[0]["used"],
            json!("12")
        );
        // rate-limited is used up even without a percent; an unknown status is taken at its percent
        assert_eq!(
            rolling(json!({"status": "rate-limited"})).unwrap(),
            vec![json!({"name": "5h", "used": 100, "resets": null})]
        );
        assert_eq!(
            rolling(json!({"status": "warning", "percent": 90})).unwrap()[0]["used"],
            json!(90)
        );
        // no percent and not rate-limited is a changed reply (the next login is tried, the cache kept)
        assert_eq!(
            rolling(json!({"status": "ok"})),
            Err(Err::Missing("percent".into()))
        );
        // an unreadable reset is no reset; a window that is null or not an object is absent
        assert_eq!(
            rolling(json!({"status": "ok", "percent": 12, "resetsAt": "soon"})).unwrap()[0]
                ["resets"],
            Value::Null
        );
        // a window that isn't an object is a changed reply, and an absent one (null) is just absent
        let not_object = opencode_limits(
            &json!({"usage": {"rolling": "x", "weekly": null, "monthly": {"status": "ok", "percent": 1}}}),
        );
        assert_eq!(not_object, Err(Err::Missing("percent".into())));
        let one = opencode_limits(&json!({"usage": {"rolling": null, "weekly": null, "monthly": {"status": "ok", "percent": 1}}})).unwrap();
        assert_eq!(one.len(), 1);
        let all_null =
            opencode_limits(&json!({"usage": {"rolling": null, "weekly": null, "monthly": null}}));
        assert_eq!(all_null, Err(Err::Missing("usage windows".into())));
        assert_eq!(
            opencode_limits(&json!({"usage": []})),
            Err(Err::Missing("usage".into()))
        );
    }

    #[test]
    fn fx_odd_output() {
        // an empty wallet reads as used up; CRLF line ends and trailing spaces parse like plain ones
        let empty = fx_limits("[credits] balance=0\n[credits] used=0\n").unwrap();
        assert_eq!(
            empty,
            vec![json!({"name": "Credits", "used": 100, "resets": null, "value": "$0.00 left"})]
        );
        let crlf = fx_limits("[credits] balance=4.7\r\n[credits] used=0.3\r\n").unwrap();
        assert_eq!(
            crlf,
            vec![json!({"name": "Credits", "used": 6.0, "resets": null, "value": "$4.70 left"})]
        );
        let spaced =
            fx_limits("noise\n[credits] balance=4.7  \n[credits] used=0.3  \nfx: done\n").unwrap();
        assert_eq!(spaced, crlf);
        // both numbers on one line, or a number that isn't one, is a missing value — never 0
        for out in [
            "[credits] balance=1 used=2\n",
            "[credits] balance=abc\n[credits] used=1\n",
            "[credits] balance=\n[credits] used=\n",
            "[CREDITS] balance=1\n[credits] used=1\n",
        ] {
            assert_eq!(
                fx_limits(out),
                Err(Err::Missing("balance".into())),
                "{out:?}"
            );
        }
        assert_eq!(
            fx_limits("[credits] balance=1\n[credits] used=\n"),
            Err(Err::Missing("used".into()))
        );
    }

    #[test]
    fn kiro_odd_usage_shapes() {
        let now = utc(2026, 12, 9, 12, 0);
        // the precise fields win when present; a null one falls back to the rounded one
        let rounded = json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "currentUsageWithPrecision": null, "usageLimit": 50, "usageLimitWithPrecision": null}]});
        assert_eq!(
            kiro_limits(&rounded, now).unwrap(),
            vec![json!({"name": "Credits", "used": 2.0, "resets": null, "value": "1/50"})]
        );
        // a reset in epoch milliseconds or as a quoted timestamp is read like the float of epoch seconds
        for reset in [
            json!(1798761600.0),
            json!(1798761600000i64),
            json!("1798761600"),
        ] {
            let data = json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "usageLimit": 50, "nextDateReset": reset}]});
            assert_eq!(
                kiro_limits(&data, now).unwrap()[0]["resets"],
                json!(1798761600.0),
                "{reset}"
            );
        }
        // a list item that isn't an object, or carries quoted numbers, makes the non-empty list a
        // changed reply — not "no plan", which would wipe the cache
        for list in [
            json!([null]),
            json!([{"displayNamePlural": "Credits", "currentUsage": "1", "usageLimit": "50"}]),
            json!(["x"]),
        ] {
            let bad = kiro_limits(&json!({"usageBreakdownList": list}), now);
            assert_eq!(
                bad,
                Err(Err::Missing("usage numbers in usageBreakdownList".into())),
                "{bad:?}"
            );
        }
        // a trial that is ACTIVE but carries no numbers adds no trial bar; neither does an expired one
        for trial in [
            json!({"freeTrialStatus": "ACTIVE"}),
            json!({"freeTrialStatus": "EXPIRED", "currentUsageWithPrecision": 1.0, "usageLimitWithPrecision": 500.0}),
            Value::Null,
        ] {
            let data = json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 1, "usageLimit": 50, "freeTrialInfo": trial}]});
            assert_eq!(kiro_limits(&data, now).unwrap().len(), 1, "{data}");
        }
        // a missing name reads "Credits"
        let unnamed = kiro_limits(
            &json!({"usageBreakdownList": [{"currentUsage": 1, "usageLimit": 50}]}),
            now,
        )
        .unwrap();
        assert_eq!(unnamed[0]["name"], json!("Credits"));
    }

    #[test]
    fn nous_odd_account_shapes() {
        let empty = vec![
            json!({"name": "Credits", "used": 100, "resets": null, "value": "$0.00 left", "extra": true}),
        ];
        // no subscription at all is an account with nothing in it: a $0 credits bar, out of the panel's pick
        for data in [
            json!({"subscription": null}),
            json!({"subscription": {}}),
            json!({"subscription": {"plan": "Free", "monthly_credits": 0, "credits_remaining": 0}}),
        ] {
            assert_eq!(nous_limits(&data).unwrap(), empty, "{data}");
        }
        // more left than the plan holds (a bonus): nothing spent, never a negative bar
        let bonus =
            nous_limits(&json!({"subscription": {"monthly_credits": 20, "credits_remaining": 30}}))
                .unwrap();
        assert_eq!(bonus[0]["used"], json!(0.0));
        assert_eq!(bonus[0]["value"], json!("$30.00 left"));
        // a reset that isn't an ISO string fails the reply (the cached numbers stay)
        let epoch_end = nous_limits(
            &json!({"subscription": {"monthly_credits": 20, "credits_remaining": 5, "current_period_end": 1798000000}}),
        );
        assert!(epoch_end.is_err());
        // window plans: a gauge without a name reads "Usage"; a zero reset time is an epoch-0 reset
        let gauges = json!({"usage_window": {"gauges": [{"used_bp": 100}, {"id": "d", "used_bp": 2500, "resets_at_ms": 0}]}, "subscription": {}});
        assert_eq!(
            nous_limits(&gauges).unwrap(),
            vec![
                json!({"name": "Usage", "used": 1.0, "resets": null}),
                json!({"name": "d", "used": 25.0, "resets": 0.0})
            ]
        );
        // gauges present but with quoted numbers are a changed reply, not "no plan"
        let quoted = nous_limits(
            &json!({"usage_window": {"gauges": [{"id": "d", "used_bp": "2500"}]}, "subscription": {}}),
        );
        assert_eq!(quoted, Err(Err::Missing("gauges with used_bp".into())));
    }

    #[test]
    fn out_of_range_percents_clamp_in_every_row() {
        // a parser may pass a percent outside 0..100 through (150 from Mistral's pay-as-you-go, -50 from
        // an Antigravity fraction over 1): the printed row and its cache update clamp it, for every provider
        let now = 0.0;
        for name in [
            "Claude",
            "Codex",
            "Grok Build",
            "Antigravity",
            "OpenRouter",
            "Mistral",
            "OpenCode",
            "fx",
            "Kiro",
            "Nous",
        ] {
            for (used, want) in [
                (json!(150), json!(100.0)),
                (json!(-5), json!(0.0)),
                (json!(90.4), json!(90.4)),
            ] {
                let limits = vec![json!({"name": "X", "used": used, "resets": null})];
                // a ticket count, so Codex's row is a live fetch and not its session-log fallback (which writes nothing)
                let (provider, update) = row(
                    name,
                    "/d",
                    &Ok((String::new(), limits, Some(1))),
                    &Map::new(),
                    now,
                )
                .unwrap();
                assert_eq!(provider["limits"][0]["used"], want, "{name} {used}");
                assert_eq!(
                    update.unwrap()["limits"][0]["used"],
                    want,
                    "{name} {used} (cache)"
                );
            }
        }
    }

    #[test]
    fn error_replies_keep_the_cached_numbers() {
        // HTTP 429 / 401 / 403 and an HTML error page (the body isn't JSON) all end as an error row that
        // shows the cached numbers and says why; nothing is written back to the cache
        let mut cache = Map::new();
        cache.insert(
    "Claude:/h/.claude".to_string(),
    json!({"account": "a@e", "fetched": 5, "limits": [{"name": "Session", "used": 42.0, "resets": null, "window": 18000}], "tickets": 0}),
);
        let html = Err::from(
            serde_json::from_str::<Value>(
                "<html><body><h1>503 Service Unavailable</h1></body></html>",
            )
            .unwrap_err(),
        );
        let errors = [
            (
                Err::Other("HTTP Error 429: Too Many Requests".into()),
                "HTTP Error 429: Too Many Requests",
            ),
            (
                Err::Other("HTTP Error 401: Unauthorized".into()),
                "HTTP Error 401: Unauthorized",
            ),
            (
                Err::Other("HTTP Error 403: Forbidden".into()),
                "HTTP Error 403: Forbidden",
            ),
            (html, "unexpected value in the reply"),
        ];
        for (e, want) in errors {
            let (provider, update) = row("Claude", "/h/.claude", &Err(e), &cache, 0.0).unwrap();
            assert_eq!(
                provider["limits"], cache["Claude:/h/.claude"]["limits"],
                "{want}"
            );
            assert_eq!(provider["error"], want);
            assert_eq!(provider["account"], "a@e");
            assert!(
                update.is_none(),
                "{want}: an error row never writes the cache"
            );
        }
    }

    // ---- 0.15 bug hunt ----

    #[test]
    fn network_failures_say_so() {
        // offline used to read "unexpected value in the reply", as if the provider had changed its page
        let refused = {
            // a port nothing listens on: bound once to learn a free one, then closed again
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            super::get(&format!("http://127.0.0.1:{port}/"), &[]).unwrap_err()
        };
        assert_eq!(why("Claude", &refused), "couldn't connect");
        assert_eq!(why("Claude", &http_err(ureq::Error::HostNotFound)), "couldn't connect");
        assert_eq!(why("Claude", &http_err(ureq::Error::Timeout(ureq::Timeout::Global))), "timed out");
        assert_eq!(why("Claude", &http_err(ureq::Error::StatusCode(429))), "HTTP Error 429: Too Many Requests");
        // anything else still goes through the same cleaning as before
        assert_eq!(why("Claude", &http_err(ureq::Error::BadUri("user@example.com".into()))), "unexpected value in the reply");
    }

    #[test]
    fn grok_without_a_percent_claims_neither_a_plan_nor_its_end() {
        // the whole real reply after the plan ended (2026-11-08). One from a live plan with nothing used
        // since the reset has the same fields (T3 Code's grok provider), so it must not read as 0% used,
        // and "no active plan" alone is wrong for the live one
        let reply = json!({"currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "start": "2026-11-07T18:59:33.334+00:00", "end": "2026-11-14T18:59:33.334+00:00"},
                           "isUnifiedBillingUser": true, "prepaidBalance": {"val": 0}, "topUpMethod": "TOP_UP_METHOD_SAVED_PAYMENT_METHOD",
                           "billingPeriodStart": "2026-11-07T18:59:33.334+00:00", "billingPeriodEnd": "2026-11-14T18:59:33.334+00:00"});
        let limits = grok_limits(&reply).unwrap();
        assert_eq!(limits, Vec::<Value>::new());
        let (provider, _) = row("Grok Build", "/h/.grok", &Ok(("a@e".into(), limits, None)), &Map::new(), 0.0).unwrap();
        assert_eq!(provider["error"], "nothing used yet this week, or no active plan");
        let (provider, _) = row("Kiro", "/h/k", &Ok((String::new(), vec![], None)), &Map::new(), 0.0).unwrap();
        assert_eq!(provider["error"], "no active plan");
    }

    #[test]
    fn signed_out_accounts_are_hidden() {
        let d = tmp("signed-out");
        let p = d.to_str().unwrap();
        // Claude Code keeps MCP logins in the same file, so it outlives the account's own login
        for file in [r#"{"mcpOAuth": {"linear": {}}}"#, r#"{"claudeAiOauth": null}"#, "{}"] {
            fs::write(d.join(".credentials.json"), file).unwrap();
            assert_eq!(super::claude(p), Err(Err::NotFound), "{file}");
        }
        // grok's login file with no login left in it
        fs::write(d.join("auth.json"), "{}").unwrap();
        assert_eq!(super::grok_proxy(p), Err(Err::NotFound));
        // the guest Hermes stores for its connectors when nobody is signed in to Nous
        let mut guest = json!({"auth_method": "anonymous", "account_tier": "anonymous", "anon_token": "anon_x", "client_id": "nas-anonymous"});
        assert_eq!(nous_login("nous-guest", guest.clone()), Err(Err::NotFound));
        // the same guest on Hermes' free welcome trial has a short-lived token of its own
        guest["access_token"] = json!("x");
        guest["expires_at"] = json!("2026-12-20T10:15:00+00:00");
        assert_eq!(nous_login("nous-trial", guest), Err(Err::NotFound));
        // an opencode (or kiro-cli) database from before the table existed holds no login either
        let db = d.join("old.db");
        rusqlite::Connection::open(&db).unwrap().execute_batch("CREATE TABLE session (id TEXT);").unwrap();
        assert_eq!(sqlite_texts(db.to_str().unwrap(), "SELECT value FROM credential"), Err(Err::NotFound));
        let _ = fs::remove_dir_all(&d);
    }

    /// nous_at() on a made-up `auth.json` with this `providers.nous`.
    fn nous_login(tag: &str, nous: Value) -> Fetch {
        let d = tmp(tag);
        let file = d.join("auth.json");
        let auth = json!({"version": 1, "active_provider": "nous", "credential_pool": {}, "providers": {"nous": nous}, "updated_at": "2026-12-20T10:00:00+00:00"});
        fs::write(&file, auth.to_string()).unwrap();
        let fetched = nous_at(file.to_str().unwrap());
        let _ = fs::remove_dir_all(&d);
        fetched
    }

    /// What Hermes leaves of a login the portal refused (seen by running it on a made-up one).
    fn nous_refused() -> Value {
        json!({"client_id": "hermes-cli", "inference_base_url": "https://inference.example/v1", "portal_base_url": "https://portal.example",
            "scope": "inference:invoke", "tls": {"insecure": false, "ca_bundle": null}, "token_type": "Bearer",
            "last_auth_error": {"provider": "nous", "code": "invalid_grant", "message": "Invalid refresh token",
                "reason": "runtime_access_refresh_failure", "relogin_required": true, "at": "2026-12-20T10:00:00+00:00"}})
    }

    #[test]
    fn a_refused_nous_login_says_signed_out() {
        let e = nous_login("nous-refused", nous_refused());
        let mut cache = Map::new();
        cache.insert("Nous:nous".into(), json!({"account": "", "fetched": 5, "limits": [{"name": "Credits", "used": 75, "resets": null}]}));
        let (provider, update) = row("Nous", "nous", &e, &cache, 0.0).unwrap();
        assert_eq!(provider["error"], "signed out, run \"hermes auth add nous\" to sign in again");
        // like after any failed fetch: the last numbers stay, with their age, and the cache is left alone
        assert_eq!((&provider["limits"][0]["used"], &provider["fetched"]), (&json!(75), &json!(5)));
        assert_eq!(update, None);
    }

    #[test]
    fn nous_without_expiry_uses_the_portal_reply() {
        use std::io::{BufRead, BufReader, Write};
        let page = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut login = nous_refused(); // a token next to an older refusal
        login["access_token"] = json!("made-up");
        login["portal_base_url"] = json!(format!("http://{}", page.local_addr().unwrap()));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = page.accept().unwrap();
            let lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let head: Vec<_> = lines.take_while(|l| !l.is_empty()).collect();
            assert_eq!(head[0], "GET /api/oauth/account HTTP/1.1");
            assert!(head
                .iter()
                .any(|l| l.eq_ignore_ascii_case("Authorization: Bearer made-up")));
            let body = r#"{"subscription":{"monthly_credits":20,"credits_remaining":5}}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let (_, limits, _) = nous_login("nous-no-expiry", login).unwrap();
        server.join().unwrap();
        assert_eq!(limits[0]["used"], 75.0);
    }

    #[test]
    fn a_changed_nous_login_file_still_says_so() {
        let incomplete = json!({"client_id": "hermes-cli", "token_type": "Bearer"});
        assert_eq!(
            nous_login("nous-no-token", incomplete),
            Err(Err::LoginField("access_token"))
        );
        let e = nous_login("nous-changed", json!({"expires_at": "private"})).unwrap_err();
        assert_eq!(
            why("Nous", &e),
            "missing or invalid expires_at in saved login"
        );
        let incomplete = json!({"expires_at": "9999-12-31T23:59:59Z", "access_token": ""});
        assert_eq!(nous_login("nous-empty-token", incomplete), Err(Err::LoginField("access_token")));
        let expired = json!({"expires_at": "2000-01-01T00:00:00Z", "refresh_token": "made-up"});
        assert_eq!(nous_login("nous-expired", expired), Err(Err::Other("updates after next hermes use".into())));
    }

    #[test]
    fn a_refused_claude_login_says_signed_out() {
        // what Claude Code 2.1.356 leaves of a refused login (seen by running it on a made-up one)
        let d = tmp("claude-refused");
        let creds = r#"{"claudeAiOauth": {"accessToken": "", "refreshToken": "", "expiresAt": 0, "scopes": ["user:inference"], "subscriptionType": "pro"}}"#;
        fs::write(d.join(".credentials.json"), creds).unwrap();
        let e = super::claude(d.to_str().unwrap()).unwrap_err();
        assert_eq!(why("Claude", &e), "signed out, run /login in Claude Code to sign in again");
        // with a refresh token left, Claude Code can still renew it by itself
        fs::write(d.join(".credentials.json"), creds.replace(r#""refreshToken": """#, r#""refreshToken": "x""#)).unwrap();
        assert_eq!(why("Claude", &super::claude(d.to_str().unwrap()).unwrap_err()), "updates after next claude use");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_monthly_cursor_plan_alone_shows_no_grok_card() {
        // someone with Cursor and no Grok login got an empty "Grok Build" card with an error on it
        let e: Fetch = other(CURSOR_MONTHLY);
        let key = "Grok Build:/h/.grok".to_string();
        assert!(row("Grok Build", "/h/.grok", &e, &Map::new(), 0.0).is_none());
        let mut cache = Map::new();
        cache.insert(key.clone(), json!({"account": "", "limits": [], "fetched": 5}));
        assert!(row("Grok Build", "/h/.grok", &e, &cache, 0.0).is_none());
        // with real Grok numbers cached the card stays, and says why they are old
        cache.insert(key, json!({"account": "a@e", "fetched": 5, "limits": [{"name": "Weekly", "used": 12, "resets": null}]}));
        let (provider, _) = row("Grok Build", "/h/.grok", &e, &cache, 0.0).unwrap();
        assert_eq!(provider["limits"][0]["used"], 12);
        assert_eq!(provider["error"], CURSOR_MONTHLY);
    }

    #[test]
    fn claude_single_model_weeks_are_extra() {
        // a used-up Opus or Sonnet week leaves the other models usable, like the `limits` list's
        // model buckets: it must not drag the panel to 0% or Claude out of the best pick
        let (limits, _) = claude_parse(
            &json!({"seven_day": {"utilization": 20}, "seven_day_opus": {"utilization": 3}, "seven_day_sonnet": {"utilization": 100}}),
            0.0,
        )
        .unwrap();
        let extra: Vec<_> = limits.iter().map(|l| (l["name"].as_str().unwrap(), l["extra"] == json!(true))).collect();
        assert_eq!(extra, [("Weekly", false), ("Weekly Opus", true), ("Weekly Sonnet", true)]);
        // a cache from before this says nothing: the failed-fetch row adds it
        let mut cache = Map::new();
        cache.insert("Claude:/h/extra".into(), json!({"account": "a@e", "limits": [{"name": "Weekly", "used": 20}, {"name": "Weekly Opus", "used": 3}, {"name": "Weekly Sonnet", "used": 100}]}));
        let (provider, _) = row("Claude", "/h/extra", &other("timed out"), &cache, 0.0).unwrap();
        let extra: Vec<_> = provider["limits"].as_array().unwrap().iter().map(|l| l["extra"] == json!(true)).collect();
        assert_eq!(extra, [false, true, true]);
    }

    // ---- Claude's shared request allowance (HTTP 429) ----

    /// Claude accounts in a temp folder, and a local stand-in for the usage page that counts who asks.
    struct Rig {
        dirs: Vec<String>,
        cache: String,
        says: Arc<Mutex<HashMap<String, Vec<Reply>>>>,
        asked: Arc<Mutex<Vec<String>>>,
        _ids: std::sync::MutexGuard<'static, ()>, // another test clears the identity map
    }
    /// (status, Retry-After, % used)
    type Reply = (u16, &'static str, u32);
    const TOO_MANY: &str = "HTTP Error 429: Too Many Requests";

    impl Rig {
        fn new(tag: &str, accounts: &[&str]) -> Rig {
            let _ids = CACHE_ID_TEST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let root = tmp(tag);
            let page = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", page.local_addr().unwrap());
            let path = |name: &str| root.join(name).to_str().unwrap().to_string();
            let rig = Rig {
                dirs: accounts.iter().map(|a| path(a)).collect(),
                cache: path("leftovers.json"),
                says: Arc::default(),
                asked: Arc::default(),
                _ids,
            };
            for (dir, account) in rig.dirs.iter().zip(accounts) {
                fs::create_dir_all(dir).unwrap();
                fs::write(format!("{dir}/url"), &url).unwrap();
                rig.login(dir, account);
            }
            let (says, asked) = (rig.says.clone(), rig.asked.clone());
            std::thread::spawn(move || {
                use std::io::{BufRead, BufReader, Write};
                for stream in page.incoming() {
                    let mut stream = stream.unwrap();
                    let head = BufReader::new(stream.try_clone().unwrap()).lines().map(Result::unwrap);
                    let head: Vec<String> = head.take_while(|l| !l.is_empty()).collect();
                    let auth = head.iter().find(|l| l.to_lowercase().starts_with("authorization:")).unwrap();
                    let account = auth.rsplit(' ').next().unwrap().to_string();
                    let (status, retry_after, used) = {
                        let mut says = says.lock().unwrap();
                        let next = says.get_mut(&account).unwrap();
                        if next.len() > 1 { next.remove(0) } else { next[0] } // the last answer stays
                    };
                    asked.lock().unwrap().push(account);
                    let body = json!({
                        "seven_day": {"utilization": used, "resets_at": null},
                        "cedar_ember": {"eligible": true, "grants": [{"usable_now": true, "resets_left": 1}]},
                    });
                    let body = if status == 200 { body.to_string() } else { "{}".into() };
                    let retry = if retry_after.is_empty() { String::new() } else { format!("retry-after: {retry_after}\r\n") };
                    let len = body.len();
                    write!(stream, "HTTP/1.1 {status} X\r\n{retry}content-length: {len}\r\nconnection: close\r\n\r\n{body}").unwrap();
                }
            });
            rig
        }
        fn login(&self, dir: &str, account: &str) {
            let creds = json!({"claudeAiOauth": {"accessToken": account, "expiresAt": 9e12, "accountUuid": account, "organizationUuid": "org"}});
            fs::write(format!("{dir}/.credentials.json"), creds.to_string()).unwrap();
            let info = json!({"oauthAccount": {"emailAddress": format!("{account}@e")}});
            fs::write(format!("{dir}/.claude.json"), info.to_string()).unwrap();
        }
        fn say(&self, account: &str, replies: &[Reply]) {
            self.says.lock().unwrap().insert(account.into(), replies.to_vec());
        }
        fn asked(&self, account: &str) -> usize {
            self.asked.lock().unwrap().iter().filter(|a| *a == account).count()
        }
        /// One run of the helper.
        fn run(&self, live: bool) -> Vec<Value> {
            let fetch: fn(&str) -> Fetch = |d| claude_at(d, &fs::read_to_string(format!("{d}/url")).unwrap());
            let tasks: Vec<Task> = self.dirs.iter().map(|d| ("Claude", d.clone(), fetch)).collect();
            run(&tasks, &self.cache, live)
        }
        /// A run that asks nobody. Its rows say so (`reused`), which is taken off to compare them with others.
        fn run_unasked(&self, live: bool) -> Vec<Value> {
            let asked = self.asked.lock().unwrap().len();
            let mut rows = self.run(live);
            assert_eq!(self.asked.lock().unwrap().len(), asked);
            for row in &mut rows {
                assert_eq!(row.as_object_mut().unwrap().remove("reused"), Some(json!(true)));
            }
            rows
        }
        /// Let time go by: everything in the cache happened that much longer ago.
        fn wait(&self, minutes: f64) {
            let mut cache = cache_read(&self.cache);
            for entry in cache.values_mut() {
                for k in ["fetched", "until"] {
                    if let Some(t) = entry[k].as_f64() {
                        entry[k] = json!(t - minutes * 60.0);
                    }
                }
            }
            cache_write(&self.cache, &cache).unwrap();
        }
    }
    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(Path::new(&self.cache).parent().unwrap());
        }
    }
    /// Minutes from now until the row's account may be asked again.
    fn asks_in(row: &Value) -> f64 {
        ((row["next_ask"].as_f64().unwrap() - now()) / 60.0 * 10.0).round() / 10.0
    }

    #[test]
    fn claude_read_a_moment_ago_is_not_asked_again() {
        let rig = Rig::new("claude-reuse", &["a"]);
        rig.say("a", &[(200, "", 40), (200, "", 55)]);
        let first = rig.run(false);
        assert_eq!((rig.asked("a"), &first[0]["error"]), (1, &Value::Null));
        // the same row again (numbers, tickets, when they were read), without a request
        assert_eq!(rig.run_unasked(false), first);
        rig.wait(3.9);
        rig.run_unasked(false);
        // --live asks anyway, and so does anyone once the read is 4 minutes old
        assert_eq!(rig.run(true)[0]["limits"][0]["used"], 55);
        assert_eq!(rig.asked("a"), 2);
        rig.wait(4.0);
        rig.run(false);
        assert_eq!(rig.asked("a"), 3);
        // a read from "the future" (the clock was set back) has no known age: ask
        rig.wait(-60.0);
        rig.run(false);
        assert_eq!(rig.asked("a"), 4);
        // a recent read without any limits still says why the card is empty
        let empty = Map::from_iter([("Claude:/h".to_string(), json!({"account": "a@e", "limits": [], "fetched": 1}))]);
        assert_eq!(row("Claude", "/h", &Err(Err::Recent), &empty, 0.0).unwrap().0["error"], "no active plan");
    }

    #[test]
    fn claude_429_makes_the_next_calls_wait() {
        let rig = Rig::new("claude-429", &["a"]);
        rig.say("a", &[(200, "", 40)]);
        rig.run(false);
        rig.wait(5.0);
        // a longer Retry-After counts, up to an hour; a shorter one or nonsense doesn't
        for (n, (header, pause)) in [("0", 3.0), ("", 3.0), ("-5", 3.0), ("soon", 3.0), ("1800", 30.0), ("999999", 60.0)].into_iter().enumerate() {
            rig.say("a", &[(429, header, 0)]);
            let row = rig.run(false);
            assert_eq!((rig.asked("a"), &row[0]["reused"]), (n + 2, &Value::Null), "Retry-After: {header}");
            // nobody asks again before the pause is over, --live included
            let held = (rig.run_unasked(false), rig.run_unasked(true));
            // all three show the old numbers, and say so
            assert_eq!((&row[0]["error"], &row[0]["limits"][0]["used"]), (&json!(TOO_MANY), &json!(40)));
            assert_eq!(asks_in(&row[0]), pause, "Retry-After: {header}");
            assert_eq!(held, (row.clone(), row));
            rig.wait(pause);
        }
        // a pause stored by a clock that was years ahead doesn't silence the account for years
        rig.wait(-1e6);
        let asked = rig.asked("a");
        rig.run(false);
        assert_eq!(rig.asked("a"), asked + 1);
    }

    #[test]
    fn claude_recovers_after_a_429() {
        let rig = Rig::new("claude-recovers", &["a"]);
        rig.say("a", &[(200, "", 40), (429, "", 0), (200, "", 70), (429, "", 0)]);
        rig.run(false);
        rig.wait(5.0);
        assert_eq!(rig.run(false)[0]["error"], TOO_MANY);
        rig.run(false); // too early: asking now would only use up the answer the next call is due
        rig.wait(3.0);
        let row = &rig.run(false)[0];
        assert_eq!((&row["error"], &row["next_ask"]), (&Value::Null, &Value::Null), "live again");
        assert_eq!((&row["limits"][0]["used"], &row["tickets"]), (&json!(70), &json!(1)));
        assert!((now() - row["fetched"].as_f64().unwrap()).abs() < 60.0);
    }

    #[test]
    fn one_claude_accounts_429_does_not_hold_back_the_others() {
        let rig = Rig::new("claude-others", &["a", "b"]);
        rig.say("a", &[(429, "0", 0)]);
        rig.say("b", &[(200, "", 10), (200, "", 20)]);
        let rows = rig.run(false);
        assert_eq!((&rows[0]["error"], &rows[1]["error"]), (&json!(TOO_MANY), &Value::Null));
        rig.wait(1.0);
        let rows = rig.run(true);
        assert_eq!((rig.asked("a"), rig.asked("b")), (1, 2));
        assert_eq!((&rows[0]["error"], &rows[1]["limits"][0]["used"]), (&json!(TOO_MANY), &json!(20)));
    }

    #[test]
    fn one_account_in_two_folders_has_one_pause() {
        let rig = Rig::new("claude-twice", &["a", "b"]);
        rig.say("a", &[(429, "0", 0)]);
        rig.say("b", &[(200, "", 10)]);
        rig.run(false);
        rig.login(&rig.dirs[1], "a");
        assert_eq!(rig.run_unasked(false)[1]["error"], TOO_MANY);
    }

    #[test]
    fn helpers_at_once_keep_a_valid_cache() {
        let rig = Rig::new("claude-at-once", &["a", "b"]);
        let codex = json!({"account": "c@e", "limits": [], "tickets": 3, "fetched": 5.0});
        cache_write(&rig.cache, &Map::from_iter([("Codex:/h".to_string(), codex.clone())])).unwrap();
        rig.say("a", &[(200, "", 40)]);
        rig.say("b", &[(200, "", 50), (429, "0", 0)]); // one answer, then too many
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| rig.run(true));
            }
        });
        let cache: Map<String, Value> = serde_json::from_str(&fs::read_to_string(&rig.cache).unwrap()).unwrap();
        assert_eq!(cache["Codex:/h"], codex);
        // the 429s the other helpers got didn't cost b the numbers one of them had read
        let asked = rig.asked.lock().unwrap().len();
        let rows = rig.run(false);
        assert_eq!((&rows[0]["limits"][0]["used"], &rows[1]["limits"][0]["used"]), (&json!(40), &json!(50)));
        assert_eq!((&rows[0]["error"], &rows[1]["error"]), (&Value::Null, &Value::Null));
        assert_eq!(rig.asked.lock().unwrap().len(), asked, "both were read a moment ago");
    }

    #[test]
    fn another_claude_login_is_asked_right_away() {
        // `/login` into another account in the same dir: the old one's read and pause aren't its own
        let rig = Rig::new("claude-relogin", &["a"]);
        rig.say("a", &[(200, "", 40), (429, "0", 0)]);
        rig.say("b", &[(200, "", 7)]);
        rig.run(false);
        rig.login(&rig.dirs[0], "b");
        assert_eq!((&rig.run(false)[0]["limits"][0]["used"], rig.asked("b")), (&json!(7), 1));
        rig.login(&rig.dirs[0], "a");
        rig.run(false); // a's 429
        rig.login(&rig.dirs[0], "b");
        assert_eq!((&rig.run(true)[0]["error"], rig.asked("b")), (&Value::Null, 2));
        // logins that don't name their account can't be told apart, so the first one's 429 pauses neither
        for account in ["a", "b"] {
            let creds = json!({"claudeAiOauth": {"accessToken": account, "expiresAt": 9e12}});
            fs::write(format!("{}/.credentials.json", rig.dirs[0]), creds.to_string()).unwrap();
            fs::write(format!("{}/.claude.json", rig.dirs[0]), "{}").unwrap();
            rig.run(true);
        }
        assert_eq!(rig.asked("b"), 3);
    }

    #[test]
    fn a_read_is_as_old_as_its_request() {
        // not as new as the end of the run, which waits for the slowest provider
        let slow: fn(&str) -> Fetch = |_| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            Ok(("a@e".into(), vec![], Some(0)))
        };
        let d = tmp("asked-at");
        let path = d.join("leftovers.json");
        let asked = now();
        run(&[("fx", "/h".into(), slow)], path.to_str().unwrap(), false);
        assert!(cache_read(path.to_str().unwrap())["fx:/h"]["fetched"].as_f64().unwrap() < asked + 1.0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_merge_keeps_the_newer_read() {
        let d = tmp("merge-newer");
        let path = d.join("leftovers.json");
        let path = path.to_str().unwrap();
        let read = |account: &str, fetched: f64| json!({"account": account, "limits": [], "tickets": 0, "fetched": fetched});
        for (stored, ours, ours_wins) in [
            (read("a@e", 200.0), read("a@e", 100.0), false), // a slow helper merges last
            (read("a@e", 100.0), read("a@e", 200.0), true),
            (read("b@e", 200.0), read("a@e", 100.0), true), // another login's
            (read("a@e", now() + 900.0), read("a@e", 100.0), true), // the clock was set back
        ] {
            cache_write(path, &Map::from_iter([("Claude:/h".to_string(), stored.clone())])).unwrap();
            cache_merge(path, &Map::from_iter([("Claude:/h".to_string(), ours.clone())]));
            assert_eq!(cache_read(path)["Claude:/h"], if ours_wins { ours } else { stored });
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn claude_recent_read_must_match_the_organisation() {
        let _guard = CACHE_ID_TEST.lock().unwrap();
        let d = tmp("claude-recent");
        let p = d.to_str().unwrap();
        let creds = json!({"claudeAiOauth": {"accessToken": "fake", "expiresAt": (now() + 3600.0) * 1000.0,
            "accountUuid": "acc", "organizationUuid": "org"}});
        fs::write(d.join(".credentials.json"), creds.to_string()).unwrap();
        fs::write(d.join(".claude.json"), r#"{"oauthAccount":{"emailAddress":"fixture"}}"#).unwrap();
        let key = format!("Claude:{p}");
        let legacy = json!({"account": "fixture", "fetched": now() - 10.0, "limits": [{"used": 77}]});
        let mut cache = Map::from_iter([(key.clone(), legacy)]);
        assert_eq!(claude_may_ask(p, &cache, false), Ok(()));
        cache[&key]["id"] = json!("acc/other");
        assert_eq!(claude_may_ask(p, &cache, false), Ok(()));
        cache[&key]["id"] = json!("acc/org");
        assert_eq!(claude_may_ask(p, &cache, false), Err(Err::Recent));
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn claude_error_row_drops_another_accounts_numbers() {
        // `claude /login` into another account in the same dir, then a 429: the cached bars are the
        // old account's and must not stand in for the new one's
        let _guard = CACHE_ID_TEST.lock().unwrap(); // another test clears the identity map
        let d = tmp("claude-switch");
        let p = d.to_str().unwrap();
        let login = |account: &str, org: &str| {
            let creds = json!({"claudeAiOauth": {"accessToken": "x", "expiresAt": 1, "accountUuid": account, "organizationUuid": org}});
            fs::write(d.join(".credentials.json"), creds.to_string()).unwrap();
            super::claude(p) // expired, so this stops before any request
        };
        let limits = json!([{"name": "Weekly", "used": 91, "resets": null, "window": 604800}]);
        let shown = |fetch: &Fetch, id: Option<&str>| {
            let mut entry = json!({"account": "a@e", "fetched": 5, "limits": limits, "tickets": 0});
            if let Some(id) = id {
                entry["id"] = json!(id);
            }
            let mut cache = Map::new();
            cache.insert(format!("Claude:{p}"), entry);
            let (provider, _) = row("Claude", p, fetch, &cache, 0.0).unwrap();
            assert!(provider.get("id").is_none(), "the identity is cache-only");
            provider["limits"].clone()
        };
        let e = login("acc-1", "org-1");
        assert_eq!(e, other("updates after next claude use"));
        assert_eq!(shown(&e, Some("acc-1/org-1")), limits);
        assert_eq!(shown(&e, None), json!([]), "a legacy entry cannot verify the current organisation");
        // the same person in another organisation has other limits too
        let e = login("acc-1", "org-2");
        assert_eq!(shown(&e, Some("acc-1/org-1")), json!([]));
        let e = login("acc-2", "org-1");
        assert_eq!(shown(&e, Some("acc-1/org-1")), json!([]));
        // an older Claude Code names the account only in .claude.json
        let info = json!({"oauthAccount": {"emailAddress": "a@e", "accountUuid": "acc-3", "organizationUuid": "org-1"}});
        fs::write(d.join(".claude.json"), info.to_string()).unwrap();
        let e = login("", "");
        assert_eq!(shown(&e, Some("acc-3/org-1")), limits);
        assert_eq!(shown(&e, Some("acc-1/org-1")), json!([]));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn codex_shared_log_line_with_two_windows_never_beats_the_cache() {
        // a real line has Session and Weekly: `seen` must go from both, or the shared-folder guard fails
        let line = r#"{"timestamp":"2026-12-13T10:00:00Z","payload":{"rate_limits":{"primary":{"window_minutes":300,"used_percent":95,"resets_at":1797660634},"secondary":{"window_minutes":10080,"used_percent":96,"resets_at":1797660634}}}}"#;
        let mut limits = codex_log_line(line).unwrap().unwrap();
        let cached = json!({"fetched": t("2026-12-12T12:00:00Z"), "limits": [{"name": "Weekly", "used": 20}]});
        assert_eq!(stale_limits(Some(&cached), limits.clone())[0]["used"], 95, "own folder: the newer line wins");
        assert!(stale_limits(None, limits.clone()).iter().all(|l| l.get("seen").is_none()), "never printed");
        assert_eq!(take_seen(&mut limits), Some(t("2026-12-13T10:00:00Z")));
        assert!(limits.iter().all(|l| l.get("seen").is_none()), "{limits:?}");
        assert_eq!(stale_limits(Some(&cached), limits)[0]["used"], 20, "shared folder: our own numbers stay");
    }

    #[test]
    fn codex_newer_session_log_beats_an_older_live_fetch() {
        // the usage page has been failing for a day while codex itself kept working: yesterday's
        // cached 20% must not hide the 95% codex logged since
        let line = |stamp: &str| {
            format!(r#"{{"timestamp":"{stamp}","payload":{{"rate_limits":{{"primary":{{"window_minutes":10080,"used_percent":95,"resets_at":1797660634}}}}}}}}"#)
        };
        let now = t("2026-12-13T12:00:00Z");
        let mut cache = Map::new();
        cache.insert(
            "Codex:/h/.codex".to_string(),
            json!({"account": "a@e", "fetched": t("2026-12-12T12:00:00Z"), "tickets": 2,
                   "limits": [{"name": "Weekly", "used": 20, "resets": 1797660634, "window": 604800}]}),
        );
        let used = |stamp: &str| {
            let log = codex_log_line(&line(stamp)).unwrap().unwrap();
            let (provider, update) = row("Codex", "/h/.codex", &Ok(("a@e".into(), log, None)), &cache, now).unwrap();
            assert!(update.is_none());
            assert_eq!(provider["stale"], json!(true));
            assert!(provider["limits"][0].get("seen").is_none(), "the log time is internal");
            provider["limits"][0]["used"].clone()
        };
        assert_eq!(used("2026-12-13T11:00:00.677Z"), 95);
        assert_eq!(used("2026-12-12T11:00:00.677Z"), 20, "an older log still loses to the live fetch");

        // T3 Code's extra Codex accounts link to one sessions folder: a newer line there can be the
        // other account's, so its time is dropped and the account's own live numbers win
        let d = tmp("codex-shared");
        let (a, b) = (d.join("a"), d.join("b"));
        fs::create_dir_all(a.join("sessions")).unwrap();
        fs::create_dir_all(b.join("sessions")).unwrap();
        let s = |p: &Path| p.to_str().unwrap().to_string();
        assert!(!shares_sessions(&s(&a), &[s(&a), s(&b), String::new()]));
        #[cfg(unix)]
        {
            let c = d.join("c");
            fs::create_dir_all(&c).unwrap();
            std::os::unix::fs::symlink(a.join("sessions"), c.join("sessions")).unwrap();
            assert!(shares_sessions(&s(&a), &[s(&a), s(&b), s(&c)]));
            assert!(shares_sessions(&s(&c), &[s(&a), s(&c)]));
            let alias = d.join("alias");
            std::os::unix::fs::symlink(&a, &alias).unwrap();
            assert!(!shares_sessions(&s(&a), &[s(&a), s(&alias)]), "two names for one folder are not a shared account");
        }
        let _ = fs::remove_dir_all(&d);
    }


    // ---- audit r3: mutated replies never panic (deterministic, so a failure reproduces) ----

    /// Mutate a random node of `v` in place: retype it, delete it, empty it, or replace it. The
    /// leaves are the values a reply might carry by mistake: null, a bool, 0, -1, 101.5, 1e308,
    /// "", a quoted number, an ISO time.
    fn fuzz_mutate(v: &mut Value, r: &mut dyn FnMut(u64) -> u64, depth: u32) {
        if depth > 6 {
            return;
        }
        let leaf = |r: &mut dyn FnMut(u64) -> u64| match r(10) {
            0 => Value::Null,
            1 => json!(true),
            2 => json!(0),
            3 => json!(-1),
            4 => json!(101.5),
            5 => json!(1e308),
            6 => json!(""),
            7 => json!("12"),
            _ => json!("2026-12-11T00:00:00Z"),
        };
        match v {
            Value::Object(o) => {
                let keys: Vec<String> = o.keys().cloned().collect();
                if keys.is_empty() {
                    *v = leaf(&mut *r);
                    return;
                }
                let k = keys[r(keys.len() as u64) as usize].clone();
                match r(6) {
                    0 => {
                        o.remove(&k);
                    }
                    1 => {
                        o.insert(k, leaf(&mut *r));
                    }
                    2 | 3 => {
                        o.insert(
                            k,
                            if r(2) == 0 {
                                json!({})
                            } else {
                                json!([leaf(&mut *r), leaf(&mut *r)])
                            },
                        );
                    }
                    _ => {
                        if let Some(mut x) = o.remove(&k) {
                            fuzz_mutate(&mut x, &mut *r, depth + 1);
                            o.insert(k, x);
                        }
                    }
                }
            }
            Value::Array(a) => {
                if a.is_empty() {
                    *v = leaf(&mut *r);
                    return;
                }
                let i = r(a.len() as u64) as usize;
                match r(4) {
                    0 => {
                        a.remove(i);
                    }
                    1 => a[i] = leaf(&mut *r),
                    2 => a.push(json!({})),
                    _ => {
                        let mut x = a.remove(i);
                        fuzz_mutate(&mut x, &mut *r, depth + 1);
                        a.insert(i.min(a.len()), x);
                    }
                }
            }
            _ => *v = leaf(&mut *r),
        }
    }

    /// A random char-boundary index of `t`.
    fn fuzz_index(t: &str, r: &mut dyn FnMut(u64) -> u64) -> usize {
        let mut i = r(t.len() as u64 + 1) as usize;
        while !t.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    /// One fuzz target: change its fixture a few times, then parse.
    type FuzzTarget<'a> = Box<dyn FnMut(&mut dyn FnMut(u64) -> u64) + 'a>;

    #[test]
    fn mutated_replies_never_panic() {
        // Every parser, the Codex session-log reader, the T3 settings reader and the row layer, on
        // replies with a few random changes each. A failure prints the target and the case number;
        // the generator is seeded, so the same replies come up on every run: turn that reply into
        // a fixture above and fix the parser.
        const CASES: u64 = 1500;
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % n
        };
        let now = 1797000000.0;
        #[allow(clippy::type_complexity)]
        let mut targets: Vec<(&str, FuzzTarget)> = vec![
            (
                "claude_parse",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({
                        "five_hour": {"utilization": 12.0, "resets_at": "2026-12-11T17:00:00+00:00"},
                        "seven_day": {"utilization": 40, "resets_at": "2026-12-14T19:00:00+00:00"},
                        "seven_day_opus": null,
                        "seven_day_sonnet": {"utilization": 2, "resets_at": null},
                        "limits": [{"kind": "weekly_scoped", "group": "weekly", "percent": 19, "resets_at": "2026-12-14T18:59:59.653870+00:00",
                                    "scope": {"model": {"display_name": "Fable"}, "surface": null}}],
                        "cedar_ember": {"eligible": true, "next_grant_id": "g1", "grants": [
                            {"id": "g1", "usable_now": true, "paused": false, "resets_left": 2, "ends_at": "2027-01-01T00:00:00Z"}]}
                    });
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = claude_parse(&v, now);
                }),
            ),
            (
                "codex_wham",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"rate_limit": {"primary_window": {"limit_window_seconds": 18000, "used_percent": 3, "reset_at": 1797000000},
                                          "secondary_window": {"limit_window_seconds": 604800, "used_percent": 4, "reset_at": 1797300000}},
                           "rate_limit_reset_credits": {"available_count": 2}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = codex_wham(&v);
                }),
            ),
            (
                "grok_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"config": {"creditUsagePercent": 40.0, "currentPeriod": {"type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2026-12-18T18:59:33.334+00:00"}}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = grok_limits(&v["config"]);
                }),
            ),
            (
                "grok_active",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"a": {"expires_at": "2026-12-11T01:00:00Z", "key": "k", "email": "a@x"}, "b": {"expires_at": "2026-12-12T01:00:00Z", "key": "k2"}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = grok_active(&v);
                }),
            ),
            (
                "cursor_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"billingCycleStart": 1796497173000i64, "billingCycleEnd": 1797101973000i64, "planUsage": {"totalPercentUsed": 42.0, "autoPercentUsed": 41.5, "apiPercentUsed": 0.5}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = cursor_limits(&v).map(|l| is_grok_week(&l));
                }),
            ),
            (
                "antigravity models + summary",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut m = json!({"gemini-3-flash": {"displayName": "Gemini 3 Flash", "quotaInfo": {"remainingFraction": 0.5758, "resetTime": "2026-12-16T19:57:51Z"}},
                           "claude-opus": {"displayName": "Claude Opus", "quotaInfo": {"remainingFraction": 0.75, "resetTime": "2026-12-15T12:48:24Z"}},
                           "tab_flash": {"quotaInfo": {"remainingFraction": 0}}});
                    let mut s = json!({"groups": [{"displayName": "Gemini Models", "buckets": [{"bucketId": "g-weekly", "window": "weekly", "resetTime": "2026-12-16T19:57:51Z", "remainingFraction": 0.5}]},
                                      {"displayName": "Claude and GPT models", "buckets": [{"bucketId": "3p-5h", "window": "5h", "resetTime": "2026-12-12T17:48:24Z", "disabled": true, "remainingFraction": 0}]}]});
                    for _ in 0..3 {
                        fuzz_mutate(&mut m, &mut *r, 0);
                        fuzz_mutate(&mut s, &mut *r, 0);
                    }
                    let _ = antigravity_limits(&m, now)
                        .and_then(|l| antigravity_summary(&s).map(|x| antigravity_merge(l, x)));
                }),
            ),
            (
                "antigravity_cli_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"status": "SUCCESS", "command": {"data": {"groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "remaining_fraction": 0.5, "reset_time": "2026-12-16T19:57:51Z"}]},
            {"name": "Claude & GPT Models", "buckets": [{"window": "5h", "remaining_fraction": 0.25, "reset_time": "2026-12-12T17:48:24Z"}]}]}}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = antigravity_cli_limits(&v.to_string());
                    // and the text itself, cut or re-punctuated
                    let mut t = v.to_string();
                    for _ in 0..3 {
                        let i = fuzz_index(&t, &mut *r);
                        match r(3) {
                            0 => t.insert(i, '"'),
                            1 => t.truncate(i),
                            _ => t.insert(i, ' '),
                        }
                    }
                    let _ = antigravity_cli_limits(&t);
                }),
            ),
            (
                "openrouter_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut c = json!({"data": {"total_credits": 20, "total_usage": 4.9}});
                    let mut k = json!({"data": {"limit": 20, "limit_reset": "monthly", "limit_remaining": 18.5}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut c, &mut *r, 0);
                        fuzz_mutate(&mut k, &mut *r, 0);
                    }
                    let _ = openrouter_limits(&c["data"], &k["data"], now);
                }),
            ),
            (
                "mistral_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"vibe_budget": {"usage_percentage": 11.35, "initial_budget": 255.0, "currency": "EUR", "reset_at": "2027-01-01T00:00:00Z", "payg_enabled": false},
                           "api_budget": {"usage_percentage": 0.07, "initial_budget": 25.5, "currency": "EUR", "reset_at": "2027-01-01T00:00:00Z", "payg_enabled": true}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = mistral_limits(&v, now);
                }),
            ),
            (
                "opencode_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"usage": {"rolling": {"status": "ok", "percent": 12, "resetsAt": "2026-12-11T17:00:00Z"},
                                     "weekly": {"status": "ok", "percent": 40.5, "resetsAt": 1797300000000i64},
                                     "monthly": {"status": "rate-limited", "percent": 100, "resetsAt": 1798761600}}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = opencode_limits(&v);
                }),
            ),
            (
                "opencode_login",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"type": "oauth", "access": "t", "metadata": {"orgID": "o"}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = opencode_login(&v);
                }),
            ),
            (
                "kiro_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"usageBreakdownList": [{"displayNamePlural": "Credits", "currentUsage": 0, "currentUsageWithPrecision": 12.5, "usageLimit": 50, "usageLimitWithPrecision": 50.0, "nextDateReset": 1.7987616E+9,
                                                   "freeTrialInfo": {"freeTrialStatus": "ACTIVE", "currentUsageWithPrecision": 1.0, "usageLimitWithPrecision": 500.0}}]});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = kiro_limits(&v, now);
                }),
            ),
            (
                "nous_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"usage_window": {"gauges": [{"id": "day", "scope": "all", "label": "Daily", "used_bp": 2500, "resets_at_ms": 1798761600000i64}]},
                           "subscription": {"monthly_credits": 20, "credits_remaining": 5, "current_period_end": "2027-01-01T00:00:00Z"}, "purchased_credits_remaining": 0});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = nous_limits(&v);
                }),
            ),
            (
                "fx_limits",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut t =
                        "[credits] balance=4.717307997\n[credits] used=0.282692003\n".to_string();
                    for _ in 0..4 {
                        let i = fuzz_index(&t, &mut *r);
                        match r(5) {
                            0 => t.insert(i, '='),
                            1 => t.insert(i, '\n'),
                            2 => t.truncate(i),
                            3 => t.insert(i, '*'),
                            _ => {
                                let e = i + t[i..].chars().next().map_or(0, char::len_utf8);
                                t.replace_range(i..e, "é");
                            }
                        }
                    }
                    let _ = fx_limits(&t);
                }),
            ),
            (
                "codex_log_line",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut t = r#"{"timestamp":"2026-12-11T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":{"limit_id":"codex","limit_name":null,"primary":{"used_percent":5.0,"window_minutes":300,"resets_at":1797000000},"secondary":{"used_percent":12,"window_minutes":10080,"resets_at":1797300000},"credits":{"has_credits":false,"unlimited":false,"balance":"0"},"plan_type":"plus"}}}"#.to_string();
                    for _ in 0..4 {
                        let i = fuzz_index(&t, &mut *r);
                        match r(4) {
                            0 => t.insert(i, '"'),
                            1 => t.truncate(i),
                            2 => t.insert(i, '0'),
                            _ => {
                                let e = i + t[i..].chars().next().map_or(0, char::len_utf8);
                                t.replace_range(i..e, "-");
                            }
                        }
                    }
                    let _ = codex_log_line(&t);
                }),
            ),
            (
                "t3_instances",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut v = json!({"providerInstances": {"a": {"driver": "codex", "config": {"homePath": "~/c", "shadowHomePath": "~/s"}}}});
                    for _ in 0..3 {
                        fuzz_mutate(&mut v, &mut *r, 0);
                    }
                    let _ = t3_instances(&v, "codex", &["homePath", "shadowHomePath"]);
                }),
            ),
            (
                "row + refill_passed",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut entry = json!({"account": "a@e", "id": "acc", "fetched": 1796990000.0, "tickets": 2,
                               "limits": [{"name": "Weekly", "used": 40, "resets": 1797300000.0, "window": 604800, "value": "x", "extra": true}]});
                    for _ in 0..3 {
                        fuzz_mutate(&mut entry, &mut *r, 0);
                    }
                    let mut cache = Map::new();
                    cache.insert("Codex:/fuzz".to_string(), entry.clone());
                    cache.insert("fx:/fuzz".to_string(), entry.clone());
                    note_cache_id(
                        "Codex",
                        "/fuzz",
                        if r(2) == 0 {
                            "acc".into()
                        } else {
                            String::new()
                        },
                    );
                    let (name, d) = if r(3) == 0 {
                        ("Codex", "/fuzz")
                    } else {
                        ("fx", "/fuzz")
                    };
                    let limits = entry["limits"].as_array().cloned().unwrap_or_default();
                    let fetched: Fetch = match r(4) {
                        0 => Ok(("a@e".to_string(), limits.clone(), None)),
                        1 => Ok((String::new(), limits, Some(-3))),
                        2 => Err(Err::Other("HTTP Error 429: Too Many Requests".into())),
                        _ => Err(Err::NotFound),
                    };
                    if let Some((mut p, _)) = row(name, d, &fetched, &cache, now) {
                        if let Some(l) = p.get_mut("limits") {
                            refill_passed(l, now);
                        }
                    }
                }),
            ),
            (
                "time helpers",
                Box::new(|r: &mut dyn FnMut(u64) -> u64| {
                    let mut leaf = json!("2026-12-11T00:00:00Z");
                    fuzz_mutate(&mut leaf, &mut *r, 6);
                    let _ = reset_secs(Some(&leaf));
                    let _ = ts(Some(&leaf));
                    let _ = when(&leaf);
                    let _ = to_i64(&leaf);
                    let _ = num(&leaf);
                    // times anywhere from 1970 to past the year 10000, and absurd ones
                    let when = r(4) as f64 * 1e9 - 1e9 + r(1000) as f64;
                    let period = match r(3) {
                        0 => Some("day"),
                        1 => Some("week"),
                        _ => Some("month"),
                    };
                    let _ = next_reset(period, if r(4) == 0 { when * 1e12 } else { when });
                    let _ = month_window(when, when + r(8) as f64 * 1e7 - 4e7);
                    let _ = fmt_g(r(1_000_000) as f64 / 7.0 - 7e4);
                    let _ = window_name(r(200_000) as i64 - 100_000);
                }),
            ),
        ];
        for (name, run) in targets.iter_mut() {
            for case in 0..CASES {
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&mut rnd)));
                if outcome.is_err() {
                    panic!("{name} panicked on case {case} of {CASES} (fixed seed)");
                }
            }
        }
    }
}
