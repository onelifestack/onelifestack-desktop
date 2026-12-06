//! Windows signing out, restarting or shutting down (PR #8 follow-up 3). The main window (hidden or not: every top-level
//! window gets these) is subclassed for two messages:
//! - `WM_QUERYENDSESSION` (asked; it can still be cancelled): the open session's seconds so far go to the outbox and
//!   the page is nudged; tracking goes on. The answer is always "go ahead" (nothing here holds Windows up);
//! - `WM_ENDSESSION` with yes (the session really ends): the open session ends, the temporary file copies go, and this
//!   thread keeps pumping messages, so the page's `tracker_take` still gets answered, until the records are taken or
//!   [`crate::tracking::LAST_TAKE_WAIT`] is over. Windows ends the process after this returns.
use tauri::AppHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_ENDSESSION, WM_QUERYENDSESSION,
};

const SUBCLASS_ID: usize = 0x0151_0001;

/// Watches `hwnd` (the main window) for the end of the Windows session.
pub fn watch(hwnd: HWND, app: AppHandle) {
    // the handle lives for the rest of the run: the window is never destroyed before the process ends
    let data = Box::into_raw(Box::new(app)) as usize;
    // SAFETY: `hwnd` is this thread's live main window; `proc_` matches SUBCLASSPROC; `data` points to an AppHandle that
    // is never freed (leaked on purpose, one per run).
    let ok = unsafe { SetWindowSubclass(hwnd, Some(proc_), SUBCLASS_ID, data) };
    if ok == 0 {
        eprintln!("end of session: the window could not be watched; a shutdown may lose the open session's last minute");
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, data: usize) -> LRESULT {
    // SAFETY: `data` is the AppHandle leaked in `watch`, alive for the whole run.
    let app = unsafe { &*(data as *const AppHandle) };
    match msg {
        // only asked: the person can still cancel the shutdown, so tracking goes on (the open session is flushed)
        WM_QUERYENDSESSION => {
            crate::tracking::flush_now(app);
            1
        }
        WM_ENDSESSION if wp != 0 => {
            crate::tracking::finish(app);
            // RunEvent::Exit never comes after this: the temporary file copies go now
            if let Some(f) = tauri::Manager::try_state::<crate::files::OpenFiles>(app) {
                crate::files::clear(&f.root);
            }
            let until = std::time::Instant::now() + crate::tracking::LAST_TAKE_WAIT;
            while crate::tracking::waiting(app) && std::time::Instant::now() < until {
                let mut m: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: `m` is a valid MSG to fill; a null window takes this thread's messages.
                if unsafe { PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    // SAFETY: `m` was filled by PeekMessageW just above.
                    unsafe {
                        TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            // what the page didn't take is kept for the next start (issue #28)
            crate::tracking::persist(app);
            0
        }
        // SAFETY: the arguments are the ones this window procedure received.
        _ => unsafe { DefSubclassProc(hwnd, msg, wp, lp) },
    }
}
