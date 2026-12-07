//! "Start with Windows": a value under HKCU\…\Run (per user, no admin), set with the built-in
//! `reg.exe` resolved by its system path, so no registry crate is needed and a `reg.exe` dropped
//! next to the tray can't run instead. Windows 10/11's Startup Apps can also *disable* an entry
//! without removing it (StartupApproved\Run), so `enabled` checks that too.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// StartupApproved's "enabled" flag: REG_BINARY whose first byte is 02 (03 = disabled by Startup Apps).
const APPROVED_ON: &str = "020000000000000000000000";

/// `%SystemRoot%\System32\reg.exe`. No bare-name fallback: Windows would search the tray's own
/// folder and the current directory first.
fn reg_exe() -> Option<PathBuf> {
    std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join(r"System32\reg.exe"))
}

/// Run reg.exe with `args`; Some(stdout) when it exited successfully.
fn reg_output(args: &[&str]) -> Option<String> {
    let out = Command::new(reg_exe()?)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn reg(args: &[&str]) -> bool {
    reg_output(args).is_some()
}

/// Whether Windows will launch the Run entry `name`: the value exists and Startup Apps has not
/// disabled it (StartupApproved\Run's REG_BINARY starting with 03; no entry there means enabled).
pub fn enabled(name: &str) -> bool {
    if !reg(&["query", RUN, "/v", name]) {
        return false;
    }
    match reg_output(&["query", APPROVED, "/v", name]) {
        Some(out) => match out.split("REG_BINARY").nth(1) {
            Some(data) => !data.trim_start().starts_with("03"),
            None => true,
        },
        None => true, // no StartupApproved value: Windows launches the entry
    }
}

/// Add (pointing at `exe`, quoted) or remove the value, and when adding also clear the disabled
/// flag Startup Apps may have set. True when it worked.
pub fn set(name: &str, exe: &str, on: bool) -> bool {
    if on {
        reg(&[
            "add",
            RUN,
            "/v",
            name,
            "/t",
            "REG_SZ",
            "/d",
            &format!("\"{exe}\""),
            "/f",
        ]) && reg(&[
            "add",
            APPROVED,
            "/v",
            name,
            "/t",
            "REG_BINARY",
            "/d",
            APPROVED_ON,
            "/f",
        ])
    } else {
        reg(&["delete", RUN, "/v", name, "/f"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// StartupApproved's "disabled" flag (only the test writes it).
    const APPROVED_OFF: &str = "030000000000000000000000";

    #[test]
    fn run_key_round_trip() {
        let name = format!("LeftoversTest{}", std::process::id()); // not the app's real value
        let exe = r"C:\Program Files\leftovers\leftovers-tray.exe";
        let reg_exe_path = reg_exe().expect("SystemRoot is set");
        assert!(!enabled(&name));
        assert!(set(&name, exe, true));
        assert!(enabled(&name));
        let out = Command::new(&reg_exe_path)
            .args(["query", RUN, "/v", &name])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(&format!("\"{exe}\"")), "{text}");
        // disabled in Startup Apps (Run value kept): must not read as enabled
        assert!(reg(&[
            "add",
            APPROVED,
            "/v",
            &name,
            "/t",
            "REG_BINARY",
            "/d",
            APPROVED_OFF,
            "/f"
        ]));
        assert!(!enabled(&name));
        // enabling again clears the disabled flag
        assert!(set(&name, exe, true));
        assert!(enabled(&name));
        assert!(set(&name, exe, false));
        assert!(!enabled(&name));
        let _ = reg(&["delete", APPROVED, "/v", &name, "/f"]); // leave no test residue
    }
}
