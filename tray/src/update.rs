//! "Check for updates…": a manual check of GitHub's `win-v*` prereleases (plain `v*` tags are
//! Plasma widget releases and are ignored), and on Windows installing a verified new exe over
//! the running one. The check never runs on its own — only from the tray menu — and the network
//! work happens off the UI thread; only this module's pure functions are unit-tested, no real
//! update is ever run in CI.

use serde_json::Value;
use std::time::Duration;

/// The Windows releases, newest first.
pub const RELEASES_URL: &str =
    "https://api.github.com/repos/SusieeTheLinuxUser/leftovers/releases?per_page=30";
/// GitHub's API refuses requests without a User-Agent.
pub const USER_AGENT: &str = "leftovers-tray";
/// The release asset the installer downloads (also a line in SHA256SUMS).
pub const EXE_ASSET: &str = "leftovers-tray.exe";
/// The release asset holding `<sha256>  <file>` lines.
pub const SUMS_ASSET: &str = "SHA256SUMS";
/// The name the running exe is renamed to during an install, next to the exe.
#[cfg(windows)]
pub const OLD_EXE: &str = "leftovers-tray.old.exe";
/// Hard cap on a downloaded exe, so a broken reply can't fill the disk.
#[cfg(windows)]
const MAX_EXE_BYTES: u64 = 512 * 1024 * 1024;

/// One identifier of a pre-release (`0.1.0-alpha.2`): numeric ones compare numerically
/// (alpha.2 < alpha.10), alphanumeric ones lexically, and numeric < alphanumeric.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Str(String),
}

/// A parsed `0.1.0-alpha.2` version (the part of a tag after `win-v`), ordered like semver:
/// a pre-release sorts before the release itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {}
            o => return o,
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater, // 0.1.0 > 0.1.0-alpha
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&other.pre) {
                    let o = match (a, b) {
                        (PreId::Num(x), PreId::Num(y)) => x.cmp(y),
                        (PreId::Str(x), PreId::Str(y)) => x.cmp(y),
                        (PreId::Num(_), PreId::Str(_)) => Ordering::Less,
                        (PreId::Str(_), PreId::Num(_)) => Ordering::Greater,
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        }
    }
}

/// Parses `0.1.0-alpha.2` (a leading `v` and `+build` metadata are tolerated). None when malformed.
pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let s = s.split('+').next().unwrap_or(s);
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut nums = [0u64; 3];
    let mut n = 0;
    for part in core.split('.') {
        if n == 3 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums[n] = part.parse().ok()?;
        n += 1;
    }
    if n == 0 {
        return None;
    }
    let pre = match pre {
        None => Vec::new(),
        Some(p) => {
            let mut v = Vec::new();
            for id in p.split('.') {
                if id.is_empty() {
                    return None;
                }
                v.push(if id.bytes().all(|b| b.is_ascii_digit()) {
                    PreId::Num(id.parse().ok()?)
                } else {
                    PreId::Str(id.to_string())
                });
            }
            v
        }
    };
    Some(Version { major: nums[0], minor: nums[1], patch: nums[2], pre })
}

/// The running tray's version, from its manifest.
pub fn current_version() -> Version {
    parse_version(env!("CARGO_PKG_VERSION")).expect("the manifest version is valid semver")
}

/// A `win-v*` release picked from the API's list.
#[derive(Clone, Debug)]
pub struct Release {
    /// The full tag, e.g. `win-v0.1.0-alpha.2`.
    pub tag: String,
    pub version: Version,
    /// The release's page (html_url).
    pub page_url: String,
    /// The exe asset's download URL, when it is on an allowed host.
    pub exe_url: Option<String>,
    /// The exe's expected SHA-256 from SHA256SUMS, once fetched.
    pub exe_sha256: Option<String>,
    /// The SHA256SUMS asset's download URL, when it is on an allowed host.
    sums_url: Option<String>,
}

impl Release {
    /// Why the release can't be installed automatically, when it can't (None when it can):
    /// no exe asset, no SHA256SUMS published, or the checksums couldn't be downloaded.
    pub fn no_checksum_reason(&self) -> Option<&'static str> {
        // installable only when both the exe URL and its checksum exist: a checksum alone
        // (exe asset missing or off-host) must not read as "nothing to say"
        if self.exe_url.is_some() && self.exe_sha256.is_some() {
            return None;
        }
        Some(if self.exe_url.is_none() {
            "This release has no exe download on GitHub"
        } else if self.sums_url.is_none() {
            "This release publishes no SHA256SUMS"
        } else {
            "Its SHA256SUMS couldn't be downloaded"
        })
    }
}

/// The newest non-draft release whose tag starts with `win-v` (`v*` tags are the widget's).
/// `releases` is the parsed API array. Asset URLs off GitHub's hosts are dropped.
pub fn pick_release(releases: &Value) -> Option<Release> {
    let mut best: Option<Release> = None;
    for r in releases.as_array()? {
        if r["draft"].as_bool().unwrap_or(false) {
            continue;
        }
        let tag = r["tag_name"].as_str().unwrap_or("");
        let Some(rest) = tag.strip_prefix("win-v") else { continue };
        let Some(version) = parse_version(rest) else { continue };
        if best.as_ref().is_some_and(|b| b.version >= version) {
            continue;
        }
        let asset = |name: &str| {
            r["assets"]
                .as_array()?
                .iter()
                .find(|a| a["name"].as_str() == Some(name))
                .and_then(|a| a["browser_download_url"].as_str())
                .filter(|u| allowed_download_host(u))
                .map(str::to_string)
        };
        best = Some(Release {
            tag: tag.to_string(),
            version,
            page_url: r["html_url"].as_str().unwrap_or("").to_string(),
            exe_url: asset(EXE_ASSET),
            exe_sha256: None,
            sums_url: asset(SUMS_ASSET),
        });
    }
    best
}

/// Only release downloads from exactly these GitHub hosts over HTTPS are accepted. Asset
/// downloads redirect to release-assets.githubusercontent.com (or objects.githubusercontent.com);
/// suffix matching is deliberately not used, so api.github.com / gist.github.com /
/// raw.githubusercontent.com (user content) and look-alike hosts stay refused.
pub fn allowed_download_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host); // userinfo
    let host = host.split(':').next().unwrap_or(host); // port
    ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"].contains(&host)
}

/// The `<sha256>  leftovers-tray.exe` line of a SHA256SUMS file (a leading `*` on the name is
/// the binary marker). None when the file isn't listed or the hash isn't 64 hex digits.
pub fn parse_sha256sums(text: &str, file: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else { continue };
        let name = name.strip_prefix('*').unwrap_or(name);
        if name == file && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// The downloaded bytes match the published checksum (case-insensitive hex).
pub fn verify_sha256(data: &[u8], expected: &str) -> bool {
    sha256_hex(data) == expected.to_ascii_lowercase()
}

/// What the off-thread check found. `Err` texts are fixed, user-safe sentences — never a raw
/// reply body.
pub enum Check {
    UpToDate(String),
    Newer(Box<Release>),
    Err(String),
}

/// The platform's roots (the Windows cert store), not bundled WebPki, so HTTPS still verifies
/// behind antivirus HTTPS scanning (Avast/Bitdefender/Kaspersky/ESET install their own root).
fn platform_tls() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build()
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .tls_config(platform_tls())
        .build()
        .into()
}

/// An agent that follows no redirects itself: `get_checked` validates every hop against the
/// host allowlist first (GitHub's asset URLs redirect to release-assets.githubusercontent.com).
fn no_redirect_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .max_redirects(0)
        .tls_config(platform_tls())
        .build()
        .into()
}

/// Resolves a redirect `location` against the URL it came from. None when it can't be made
/// absolute (the host check refuses such a hop anyway).
fn redirect_target(current: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") || location.starts_with("http://") {
        Some(location.to_string()) // http is kept here; allowed_download_host refuses it
    } else if let Some(rest) = current.strip_prefix("https://") {
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        if let Some(p) = location.strip_prefix('/') {
            Some(format!("https://{host}/{p}"))
        } else {
            let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            Some(format!("https://{host}/{dir}/{location}"))
        }
    } else {
        None
    }
}

/// GET `url`, following redirects manually: every hop must pass the host allowlist, so an
/// allowed start URL can't be redirected off GitHub or down to plain HTTP.
fn get_checked(a: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    let mut url = url.to_string();
    for _ in 0..10 {
        if !allowed_download_host(&url) {
            return Err("The download URL isn't on GitHub — refused.".to_string());
        }
        let res = a
            .get(&url)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| match e {
                ureq::Error::StatusCode(c) => format!("GitHub replied with an error (HTTP {c})."),
                _ => "Couldn't reach GitHub.".to_string(),
            })?;
        if (300..400).contains(&res.status().as_u16()) {
            let Some(loc) = res.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return Err("GitHub sent a redirect without a location.".into());
            };
            url = redirect_target(&url, loc).ok_or("GitHub sent a bad redirect.".to_string())?;
            continue;
        }
        return Ok(res);
    }
    Err("Too many redirects.".to_string())
}

/// GET with the tray's User-Agent; errors become plain sentences.
fn get(url: &str) -> Result<String, String> {
    let mut res = agent()
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(c) => format!("GitHub replied with an error (HTTP {c})."),
            _ => "Couldn't reach GitHub.".to_string(),
        })?;
    res.body_mut()
        .read_to_string()
        .map_err(|_| "Couldn't read GitHub's reply.".to_string())
}

/// The manual check: fetch the releases, pick the newest `win-v*`, compare with the running
/// version, and when it is newer fetch SHA256SUMS for the exe's checksum.
pub fn check() -> Check {
    let text = match get(RELEASES_URL) {
        Ok(t) => t,
        Err(e) => return Check::Err(e),
    };
    let json: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Check::Err("GitHub's reply wasn't understood.".into()),
    };
    let Some(mut rel) = pick_release(&json) else {
        return Check::Err("No Windows release found on GitHub yet.".into());
    };
    if rel.version <= current_version() {
        return Check::UpToDate(env!("CARGO_PKG_VERSION").to_string());
    }
    // A newer release: attach its checksum when it publishes one (a failed fetch just leaves
    // exe_sha256 None, and the installer then refuses). The sums download follows redirects
    // only through the host-checked get_checked.
    if let Some(url) = rel.sums_url.clone() {
        let a = no_redirect_agent(Duration::from_secs(15));
        if let Ok(mut res) = get_checked(&a, &url) {
            if let Ok(text) = res.body_mut().read_to_string() {
                rel.exe_sha256 = parse_sha256sums(&text, EXE_ASSET);
            }
        }
    }
    Check::Newer(Box::new(rel))
}

/// Deletes a leftover `leftovers-tray.old.exe` next to the running exe (left by an install).
/// Called once the app is up (App::new), so a start that fails can still restore the backup.
/// Best effort: the previous process may still hold the file while it exits.
#[cfg(windows)]
pub fn remove_old_exe() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let _ = std::fs::remove_file(dir.join(OLD_EXE));
        }
    }
}

/// A post-install launch (marked `LEFTOVERS_TRAY_UPDATING`) that couldn't start: put the old
/// exe back into place and start it, so the user isn't left without a tray. True when the old
/// exe was restored and launched.
#[cfg(windows)]
pub fn restore_old_and_relaunch() -> bool {
    if std::env::var_os("LEFTOVERS_TRAY_UPDATING").is_none() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(dir) = exe.parent() else { return false };
    let old = dir.join(OLD_EXE);
    if !old.exists() {
        return false;
    }
    let failed = dir.join("leftovers-tray.failed.exe");
    let _ = std::fs::remove_file(&failed);
    if std::fs::rename(&exe, &failed).is_err() {
        return false;
    }
    if std::fs::rename(&old, &exe).is_err() {
        let _ = std::fs::rename(&failed, &exe); // put the failed one back
        return false;
    }
    // the marker makes the restored exe wait out this process's exit before claiming the event
    std::process::Command::new(&exe)
        .env("LEFTOVERS_TRAY_UPDATING", "1")
        .spawn()
        .is_ok()
}

/// Downloads the new exe, verifies it against `expected_sha256`, swaps it in over the running
/// exe (which Windows allows to be renamed while running) and starts it. Any failure rolls
/// back to the old exe. The exe keeps its path, so "Start with Windows" still points at it.
#[cfg(windows)]
pub fn install_and_restart(exe_url: &str, expected_sha256: &str) -> Result<(), String> {
    use std::io::{Read, Write};
    if !allowed_download_host(exe_url) {
        return Err("The download URL isn't on GitHub — refused.".into());
    }
    let exe = std::env::current_exe().map_err(|_| "Couldn't locate the running exe.".to_string())?;
    let dir = exe.parent().ok_or("The running exe has no directory.".to_string())?;
    let old = dir.join(OLD_EXE);
    let new = dir.join("leftovers-tray.new.exe");
    // 1. Download over HTTPS to a temp name next to the exe, capped in size. The 300 s budget
    //    matters because timeout_global also covers reading the body; redirects are followed
    //    manually so every hop passes the host allowlist.
    let a = no_redirect_agent(Duration::from_secs(300));
    let mut res = get_checked(&a, exe_url)?;
    let mut file = std::fs::File::create(&new).map_err(|_| "Couldn't write next to the exe.".to_string())?;
    let mut limited = res.body_mut().as_reader().take(MAX_EXE_BYTES + 1);
    let copied = std::io::copy(&mut limited, &mut file).map_err(|_| "Couldn't download the update.".to_string());
    let _ = file.flush();
    drop(file);
    match copied {
        Ok(n) if n <= MAX_EXE_BYTES => {}
        _ => {
            let _ = std::fs::remove_file(&new);
            return Err("Couldn't download the update.".into());
        }
    }
    // 2. Verify the SHA-256 against the release's SHA256SUMS before touching anything.
    let mut data = Vec::new();
    let hash = std::fs::File::open(&new)
        .and_then(|mut f| f.read_to_end(&mut data))
        .map(|_| sha256_hex(&data))
        .map_err(|_| "Couldn't read the downloaded file.".to_string());
    match hash {
        Ok(h) if h == expected_sha256.to_ascii_lowercase() => {}
        _ => {
            let _ = std::fs::remove_file(&new);
            return Err("The download's checksum doesn't match SHA256SUMS — nothing was installed.".into());
        }
    }
    // 3. Swap: rename the running exe aside, move the new one into its place.
    let _ = std::fs::remove_file(&old);
    if std::fs::rename(&exe, &old).is_err() {
        let _ = std::fs::remove_file(&new);
        return Err("Couldn't move the running exe aside.".into());
    }
    if std::fs::rename(&new, &exe).is_err() {
        let _ = std::fs::rename(&old, &exe); // roll back
        return Err("Couldn't move the new exe into place — the old one was restored.".into());
    }
    // 4. Start the new version; the caller quits this one. The env marker makes the new
    //    process wait out this one's exit before claiming the single-instance event.
    match std::process::Command::new(&exe).env("LEFTOVERS_TRAY_UPDATING", "1").spawn() {
        Ok(_) => Ok(()),
        Err(_) => {
            let _ = std::fs::rename(&exe, &new);
            let _ = std::fs::rename(&old, &exe); // roll back
            Err("The new version was installed but couldn't start — the old one was restored.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn version_pre_release_numbers_compare_numerically() {
        // alpha.2 < alpha.10 (a string compare would get this wrong)
        assert!(parse_version("0.1.0-alpha.2").unwrap() < parse_version("0.1.0-alpha.10").unwrap());
        assert!(parse_version("0.1.0-alpha.10").unwrap() > parse_version("0.1.0-alpha.2").unwrap());
        // pre-release < release; numeric < alphanumeric; shorter pre list < longer
        assert!(parse_version("0.1.0-alpha").unwrap() < parse_version("0.1.0").unwrap());
        assert!(parse_version("0.1.0-alpha.1").unwrap() < parse_version("0.1.0-alpha.2").unwrap());
        assert!(parse_version("0.1.0-alpha.2").unwrap() < parse_version("0.1.0-beta").unwrap());
        assert!(parse_version("0.1.0-beta.2").unwrap() < parse_version("0.1.0-beta.11").unwrap());
        assert!(parse_version("0.1.0-beta").unwrap() < parse_version("0.1.0-rc.1").unwrap());
        assert!(parse_version("0.1.0").unwrap() == parse_version("v0.1.0+build.7").unwrap());
        assert!(parse_version("0.2.0").unwrap() > parse_version("0.1.9").unwrap());
        assert_eq!(parse_version("0.1.0-alpha.2"), parse_version("0.1.0-alpha.2"));
        assert!(parse_version("0.1").is_some());
        assert!(parse_version("").is_none());
        assert!(parse_version("0.1.x").is_none());
        assert!(parse_version("0.1.0-").is_none());
        // the running version parses
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn pick_release_takes_the_newest_win_v_tag_only() {
        let releases = json!([
            {"tag_name": "v0.12.0", "html_url": "https://github.com/x/leftovers/releases/tag/v0.12.0",
             "assets": []},
            {"tag_name": "win-v0.1.0-alpha.1", "html_url": "https://github.com/x/leftovers/releases/tag/win-v0.1.0-alpha.1",
             "assets": [{"name": "leftovers-tray.exe", "browser_download_url": "https://github.com/x/leftovers/releases/download/win-v0.1.0-alpha.1/leftovers-tray.exe"},
                        {"name": "SHA256SUMS", "browser_download_url": "https://objects.githubusercontent.com/sums"}]},
            {"tag_name": "win-v0.1.0-alpha.10", "html_url": "https://github.com/x/leftovers/releases/tag/win-v0.1.0-alpha.10",
             "assets": [{"name": "leftovers-tray.exe", "browser_download_url": "https://github.com/x/leftovers/releases/download/win-v0.1.0-alpha.10/leftovers-tray.exe"}]},
            {"tag_name": "win-v0.1.0-alpha.2", "draft": true, "html_url": "", "assets": []},
            {"tag_name": "win-vnonsense", "html_url": "", "assets": []}
        ]);
        let rel = pick_release(&releases).expect("a win-v release");
        assert_eq!(rel.tag, "win-v0.1.0-alpha.10"); // alpha.10 > alpha.1, drafts and v* ignored
        assert_eq!(rel.page_url, "https://github.com/x/leftovers/releases/tag/win-v0.1.0-alpha.10");
        assert_eq!(rel.exe_url.as_deref(), Some("https://github.com/x/leftovers/releases/download/win-v0.1.0-alpha.10/leftovers-tray.exe"));
        assert!(rel.exe_sha256.is_none()); // filled in by check() after fetching SHA256SUMS
        assert!(pick_release(&json!([{"tag_name": "v0.12.0", "assets": []}])).is_none());
        assert!(pick_release(&json!([])).is_none());
        assert!(pick_release(&json!({"not": "an array"})).is_none());
    }

    #[test]
    fn pick_release_drops_asset_urls_off_github() {
        let releases = json!([{"tag_name": "win-v0.2.0", "html_url": "https://github.com/x/leftovers/releases/tag/win-v0.2.0",
            "assets": [{"name": "leftovers-tray.exe", "browser_download_url": "https://evil.example.com/leftovers-tray.exe"}]}]);
        let rel = pick_release(&releases).unwrap();
        assert!(rel.exe_url.is_none());
    }

    #[test]
    fn download_hosts_must_be_github_over_https() {
        assert!(allowed_download_host("https://github.com/SusieeTheLinuxUser/leftovers/releases/download/win-v0.1.0/leftovers-tray.exe"));
        assert!(allowed_download_host("https://objects.githubusercontent.com/github-production-release-asset/abc/leftovers-tray.exe"));
        assert!(!allowed_download_host("http://github.com/x/leftovers-tray.exe")); // no plain http
        assert!(!allowed_download_host("https://evil.example.com/github.com/x"));
        assert!(!allowed_download_host("https://github.com.evil.example.com/x"));
        assert!(!allowed_download_host("https://evilgithub.com/x"));
        assert!(!allowed_download_host("https://raw.githubusercontent.com/x/y"));
        // exact hostnames only: no subdomains (api/gist serve other content), no look-alikes
        assert!(!allowed_download_host("https://api.github.com/x"));
        assert!(!allowed_download_host("https://gist.github.com/x"));
        assert!(!allowed_download_host("https://objects.githubusercontent.com.evil.example.com/x"));
        assert!(!allowed_download_host("ftp://github.com/x"));
        assert!(!allowed_download_host("not a url"));
    }

    #[test]
    fn github_asset_redirect_to_release_assets_passes_but_raw_is_refused() {
        // a github.com asset URL redirects to release-assets.githubusercontent.com: the hop must pass
        let start = "https://github.com/SusieeTheLinuxUser/leftovers/releases/download/win-v0.1.0-alpha.1/leftovers-tray.exe";
        let hop = redirect_target(
            start,
            "https://release-assets.githubusercontent.com/12345/abc/leftovers-tray.exe?sp=r&st=2026-12-08",
        )
        .unwrap();
        assert!(allowed_download_host(&hop), "release-assets host must be allowed: {hop}");
        assert!(allowed_download_host("https://release-assets.githubusercontent.com/1/x"));
        // raw.githubusercontent.com serves user content, and a look-alike host must not pass
        assert!(!allowed_download_host("https://raw.githubusercontent.com/u/r/main/evil.exe"));
        assert!(!allowed_download_host("https://release-assets.githubusercontent.com.evil.example.com/x"));
    }

    #[test]
    fn sha256sums_line_is_found_with_or_without_binary_marker() {
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let sums = format!("{hash}  leftovers-tray.exe\n{hash} *leftovers-tray-0.1.0-windows-x64.zip\n");
        assert_eq!(parse_sha256sums(&sums, "leftovers-tray.exe").as_deref(), Some(hash));
        assert_eq!(parse_sha256sums(&sums, "leftovers-tray-0.1.0-windows-x64.zip").as_deref(), Some(hash));
        assert!(parse_sha256sums(&sums, "other.exe").is_none());
        assert!(parse_sha256sums("tooshort  leftovers-tray.exe", "leftovers-tray.exe").is_none());
        assert!(parse_sha256sums("zzzz  leftovers-tray.exe", "leftovers-tray.exe").is_none());
        assert!(parse_sha256sums("", "leftovers-tray.exe").is_none());
    }

    #[test]
    fn sha256_verify_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(verify_sha256(b"abc", "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
        assert!(!verify_sha256(b"abd", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    }

    #[test]
    fn redirect_target_resolves_absolute_and_relative_locations() {
        let cur = "https://github.com/x/leftovers/releases/download/win-v0.2.0/leftovers-tray.exe";
        assert_eq!(
            redirect_target(cur, "https://objects.githubusercontent.com/asset"),
            Some("https://objects.githubusercontent.com/asset".into())
        );
        // plain http survives resolution; the allowlist refuses it on the next hop
        let hop = redirect_target(cur, "http://evil.example.com/x").unwrap();
        assert!(!allowed_download_host(&hop));
        assert_eq!(
            redirect_target(cur, "/other/file"),
            Some("https://github.com/other/file".into())
        );
        assert_eq!(
            redirect_target(cur, "file"),
            Some("https://github.com/x/leftovers/releases/download/win-v0.2.0/file".into())
        );
        assert!(redirect_target("notaurl", "/x").is_none());
    }

    #[test]
    fn no_checksum_reason_needs_both_exe_url_and_checksum() {
        let base = Release {
            tag: "win-v0.2.0".into(),
            version: parse_version("0.2.0").unwrap(),
            page_url: "https://github.com/x/leftovers/releases/tag/win-v0.2.0".into(),
            exe_url: Some(
                "https://github.com/x/leftovers/releases/download/win-v0.2.0/leftovers-tray.exe"
                    .into(),
            ),
            exe_sha256: None,
            sums_url: Some(
                "https://github.com/x/leftovers/releases/download/win-v0.2.0/SHA256SUMS".into(),
            ),
        };
        // sums published but its download failed
        assert_eq!(base.no_checksum_reason(), Some("Its SHA256SUMS couldn't be downloaded"));
        // checksum present but no exe URL: still not installable, and now says why
        let no_exe = Release { exe_url: None, exe_sha256: Some("ab".repeat(32)), ..base.clone() };
        assert_eq!(no_exe.no_checksum_reason(), Some("This release has no exe download on GitHub"));
        // both present: installable, no reason
        let ok = Release { exe_sha256: Some("ab".repeat(32)), ..base.clone() };
        assert!(ok.no_checksum_reason().is_none());
        // no sums asset at all
        let no_sums = Release { sums_url: None, ..base };
        assert_eq!(no_sums.no_checksum_reason(), Some("This release publishes no SHA256SUMS"));
    }
}
