//! The few Win32 calls the tray needs, declared by hand (kernel32 and user32 are always linked),
//! so no bindings crate is added: one running instance, a monitor's work area, an error box.

use std::ffi::c_void;
use std::ptr;

type Handle = *mut c_void;

const ERROR_ALREADY_EXISTS: u32 = 183;
const ERROR_ACCESS_DENIED: u32 = 5;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const INFINITE: u32 = u32::MAX;
const WAIT_OBJECT_0: u32 = 0;
const ASFW_ANY: u32 = u32::MAX;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MB_ICONERROR: u32 = 0x10;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Default)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct MonitorInfo {
    size: u32,
    monitor: Rect,
    work: Rect,
    flags: u32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(attrs: *const c_void, manual: i32, initial: i32, name: *const u16) -> Handle;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
    fn SetEvent(event: Handle) -> i32;
    fn WaitForSingleObject(handle: Handle, ms: u32) -> u32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLastError() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn MonitorFromPoint(pt: Point, flags: u32) -> Handle;
    fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> i32;
    fn MessageBoxW(owner: Handle, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The first running tray's named event; other launches signal it.
pub struct Instance(Handle);
// SAFETY: an event handle may be waited on and signalled from any thread.
unsafe impl Send for Instance {}

/// Claim `name` (e.g. `Local\LeftoversTray`, per login session). None: a tray is already
/// running — it has been asked to open its popup (and allowed to take the focus), so this
/// launch should just exit. If the event can't be made at all, this launch runs unguarded.
pub fn claim(name: &str) -> Option<Instance> {
    let name = wide(name);
    // SAFETY: a NUL-terminated name; null attributes = default security. Auto-reset, unsignalled.
    let h = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
    // SAFETY: plain calls; GetLastError is read right after CreateEventW, on the same thread.
    if !h.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY); // this launch owns the foreground right now
            SetEvent(h);
            // This launch exits (or retries after the owner exits): don't let this handle
            // keep the event alive past its owner, or a retry would never see it free.
            CloseHandle(h);
        }
        return None;
    }
    if !h.is_null() {
        return Some(Instance(h));
    }
    // CreateEventW failed (h is null), so GetLastError is meaningful. When the event exists but
    // this user may not open it — an elevated copy created it in Local\ with a restrictive DACL —
    // signal it through a minimal handle anyway, so there is still exactly one tray, and exit.
    // SAFETY: a NUL-terminated name; the handle is closed after signaling — an updater retry
    // must not see this launch's handle keeping the event alive past its owner.
    if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
        if !h.is_null() {
            unsafe {
                AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(h);
                CloseHandle(h);
            }
            return None;
        }
    }
    // nothing to wait on: run unguarded
    Some(Instance(h))
}

impl Instance {
    /// Block until another launch signals. False when there is no event to wait on.
    pub fn wait(&self) -> bool {
        // SAFETY: a valid event handle, never closed while the process runs.
        !self.0.is_null() && unsafe { WaitForSingleObject(self.0, INFINITE) } == WAIT_OBJECT_0
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: a valid event handle owned by this process. Closing it on drop releases the
        // single-instance event as soon as the holder is gone — e.g. when a failed run_native
        // drops the creator closure before App::new, so a restored exe can claim immediately.
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// The work area (screen minus taskbar and docked bars) of the monitor holding the physical
/// point (x, y), as (x, y, w, h) in physical pixels. None when no monitor holds the point.
pub fn work_area(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: plain calls; `info.size` is set as GetMonitorInfoW requires.
    unsafe {
        let m = MonitorFromPoint(Point { x, y }, MONITOR_DEFAULTTONULL);
        if m.is_null() {
            return None;
        }
        let mut info = MonitorInfo {
            size: std::mem::size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(m, &mut info) == 0 {
            return None;
        }
        let r = info.work;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }
}

/// A blocking error box: the tray has no console, so a failed start would otherwise be silent.
pub fn error_box(caption: &str, text: &str) {
    let (caption, text) = (wide(caption), wide(text));
    // SAFETY: NUL-terminated strings, no owner window.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_ICONERROR,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_claim_signals_the_first() {
        let name = format!(r"Local\LeftoversTest{}", std::process::id()); // not the app's own
        let first = claim(&name).expect("first launch runs");
        assert!(claim(&name).is_none(), "second launch must exit");
        assert!(first.wait(), "the first one was signalled"); // returns at once: already set
    }

    #[test]
    fn primary_monitor_has_a_work_area() {
        // (0, 0) is always on the primary monitor; CI's runner has one
        let (_, _, w, h) = work_area(0, 0).expect("a monitor at the origin");
        assert!(w > 0 && h > 0);
        assert_eq!(work_area(i32::MIN / 2, i32::MIN / 2), None);
    }
}
