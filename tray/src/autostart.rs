//! "Start with Windows": a value under HKCU\…\Run (per user, no admin), set with the built-in
//! `reg.exe` so no registry crate is needed.

use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn reg(args: &[&str]) -> bool {
    Command::new("reg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether the Run key has a value called `name`.
pub fn enabled(name: &str) -> bool {
    reg(&["query", RUN, "/v", name])
}

/// Add (pointing at `exe`, quoted) or remove the value. True when it worked.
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
        ])
    } else {
        reg(&["delete", RUN, "/v", name, "/f"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_key_round_trip() {
        let name = format!("LeftoversTest{}", std::process::id()); // not the app's real value
        let exe = r"C:\Program Files\leftovers\leftovers-tray.exe";
        assert!(!enabled(&name));
        assert!(set(&name, exe, true));
        assert!(enabled(&name));
        let out = Command::new("reg")
            .args(["query", RUN, "/v", &name])
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains(&format!("\"{exe}\"")), "{text}");
        assert!(set(&name, exe, false));
        assert!(!enabled(&name));
    }
}
