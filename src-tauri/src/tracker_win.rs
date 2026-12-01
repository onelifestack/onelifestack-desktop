//! The tracker's Windows side: which program is in front (`GetForegroundWindow` -> process id -> exe path -> the file's
//! version info for its product name) and the idle time (`GetLastInputInfo`). Only the exe file name and the product
//! name leave this file; never a window's title, never what is on screen, never input itself (only how long ago the
//! last one was). A program whose path can't be read (an elevated one, say) is "Unknown app"; the lock screen is no app.
use std::collections::HashMap;

use crate::tracker::{App, Os};

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

/// Programs that mean "nobody is using an app": the lock screen.
const NOT_AN_APP: &[&str] = &["lockapp.exe"];

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The file name of a path, in lower case (`C:\Program Files\Google\Chrome\Application\chrome.exe` -> `chrome.exe`).
pub fn exe_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase()
}

/// The name to show: the product name, unless it is Windows' own catch-all (then the file description, "Notepad"),
/// else the exe name without `.exe`.
pub fn display_name(exe: &str, product: Option<&str>, description: Option<&str>) -> String {
    let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match clean(product) {
        Some(p) if !p.contains("Operating System") => p,
        _ => clean(description).unwrap_or_else(|| exe.trim_end_matches(".exe").to_string()),
    }
}

/// A string from a file's version info (`ProductName`, `FileDescription`), in its first listed language.
fn version_strings(path: &str) -> (Option<String>, Option<String>) {
    let p = wide(path);
    let mut ignored = 0u32;
    // SAFETY: `p` is NUL-terminated and outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(p.as_ptr(), &mut ignored) };
    if size == 0 {
        return (None, None);
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` holds `size` bytes, which is what the call may write.
    if unsafe { GetFileVersionInfoW(p.as_ptr(), 0, size, buf.as_mut_ptr().cast()) } == 0 {
        return (None, None);
    }
    let query = |key: &str| -> Option<(*const u8, u32)> {
        let k = wide(key);
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        // SAFETY: `buf` is the version info block filled above and outlives the pointer returned into it.
        let ok = unsafe { VerQueryValueW(buf.as_ptr().cast(), k.as_ptr(), &mut out, &mut len) };
        (ok != 0 && !out.is_null() && len > 0).then_some((out as *const u8, len))
    };
    let lang = query("\\VarFileInfo\\Translation").filter(|(_, len)| *len >= 4).map(|(ptr, _)| {
        // SAFETY: the entry is at least 4 bytes (checked) inside `buf`: two u16 values (language, code page), read
        // unaligned because `buf` is a byte buffer.
        let (l, c) = unsafe { ((ptr as *const u16).read_unaligned(), (ptr as *const u16).add(1).read_unaligned()) };
        format!("{l:04x}{c:04x}")
    });
    let read = |name: &str| -> Option<String> {
        for code in lang.iter().map(String::as_str).chain(["040904b0", "040904e4"]) {
            if let Some((ptr, len)) = query(&format!("\\StringFileInfo\\{code}\\{name}")) {
                // SAFETY: a string value is `len` UTF-16 units inside `buf` (with its NUL); read one by one, unaligned.
                let units: Vec<u16> = (0..len as usize).map(|i| unsafe { (ptr as *const u16).add(i).read_unaligned() }).collect();
                let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                let s = String::from_utf16_lossy(&units[..end]);
                if !s.trim().is_empty() {
                    return Some(s);
                }
            }
        }
        None
    };
    (read("ProductName"), read("FileDescription"))
}

/// The exe path of the process with `pid`, if Windows lets this user read it.
fn process_path(pid: u32) -> Option<String> {
    // SAFETY: plain call; a null handle means no access, and a handle got is closed below.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` units; the call writes at most that and sets `len` to what it wrote.
    let ok = unsafe { QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) };
    // SAFETY: `h` is the handle opened above, closed once.
    unsafe { CloseHandle(h) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

#[derive(Default)]
pub struct Windows {
    /// exe path -> app (version info is read once per program per run)
    names: HashMap<String, App>,
}

impl Os for Windows {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
    }

    fn foreground(&mut self) -> Option<App> {
        // SAFETY: plain calls; a null window means nothing is in front.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: `hwnd` came from GetForegroundWindow; `pid` receives the id.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == 0 {
            return None;
        }
        let Some(path) = process_path(pid) else { return Some(App::unknown()) };
        let exe = exe_name(&path);
        if NOT_AN_APP.contains(&exe.as_str()) {
            return None;
        }
        let app = self.names.entry(path.clone()).or_insert_with(|| {
            let (product, description) = version_strings(&path);
            App::new(&exe, &display_name(&exe, product.as_deref(), description.as_deref()))
        });
        Some(app.clone())
    }

    fn idle_ms(&self) -> u64 {
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        // SAFETY: `li` is a LASTINPUTINFO with its size set, as the call requires.
        if unsafe { GetLastInputInfo(&mut li) } == 0 {
            return 0;
        }
        // SAFETY: plain call. Both are 32-bit tick counts that wrap every 49.7 days: wrapping_sub stays right across it.
        let now = unsafe { GetTickCount() };
        now.wrapping_sub(li.dwTime) as u64
    }

    fn local_offset_ms(&self, at: i64) -> i64 {
        // epoch ms -> FILETIME (100 ns since 1601) -> UTC SYSTEMTIME -> local SYSTEMTIME (this computer's time zone,
        // with the summer time rule that applies at that instant) -> FILETIME; the difference is the offset
        let ticks = (at + 11_644_473_600_000) as u64 * 10_000;
        let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        let mut utc: SYSTEMTIME = unsafe { std::mem::zeroed() };
        let mut local: SYSTEMTIME = unsafe { std::mem::zeroed() };
        let mut back = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        // SAFETY: every pointer is to a local value of the right type that outlives the calls.
        let ok = unsafe {
            FileTimeToSystemTime(&ft, &mut utc) != 0
                && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
                && SystemTimeToFileTime(&local, &mut back) != 0
        };
        if !ok {
            return 0;
        }
        let local_ticks = ((back.dwHighDateTime as u64) << 32) | back.dwLowDateTime as u64;
        (local_ticks as i64 - ticks as i64) / 10_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_names_are_the_file_name_in_lower_case() {
        assert_eq!(exe_name(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), "chrome.exe");
        assert_eq!(exe_name(r"C:\Windows\System32\NOTEPAD.EXE"), "notepad.exe");
        assert_eq!(exe_name("odd"), "odd");
    }

    #[test]
    fn display_names_prefer_the_product_name() {
        assert_eq!(display_name("chrome.exe", Some("Google Chrome"), Some("Google Chrome")), "Google Chrome");
        assert_eq!(display_name("notepad.exe", Some("Microsoft® Windows® Operating System"), Some("Notepad")), "Notepad");
        assert_eq!(display_name("tool.exe", None, None), "tool");
        assert_eq!(display_name("tool.exe", Some("  "), Some("")), "tool");
    }

    #[test]
    fn this_computer_answers_without_crashing() {
        let mut w = Windows::default();
        let _ = w.foreground(); // whatever is in front while the tests run (or nothing on a service account)
        assert!(w.idle_ms() < 60 * 60 * 24 * 50 * 1000);
        let off = w.local_offset_ms(w.now_ms());
        assert!(off.abs() <= 14 * 3_600_000 && off % 60_000 == 0, "{off}");
        // the test runner's own exe has version info only sometimes; reading it must not crash either way
        let me = std::env::current_exe().unwrap();
        let _ = version_strings(&me.to_string_lossy());
    }
}
