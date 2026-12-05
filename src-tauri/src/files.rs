//! Vault files the webview can't show (a Word file, a spreadsheet, a zip): `bridge.js` hands their bytes to
//! [`open_file`], which asks "Open <file> in <app>?" and, on Open, writes a temporary copy and opens it with this
//! computer's default app for its type. Images, text and PDF never come here (the in-app viewer shows them).
//!
//! The copy is decrypted data in a plain file, so it is kept short-lived: one folder per run under the app's local data
//! folder (`open-files/<process id>`), written only after the person said Open, and the whole `open-files` folder is
//! deleted when the app quits and again when it starts (a file an app still holds open is left for the next start).
//! Only types with a known extension and a default app on this computer open (any other stays in the in-app viewer);
//! none of them runs code by itself, and the copy carries Mark of the Web (`Zone.Identifier`, ZoneId=3).
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use base64::Engine as _;
use serde::Deserialize;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

/// The folder under the app's local data folder that holds the temporary copies.
pub const FOLDER: &str = "open-files";
/// The largest file opened this way.
pub const MAX_BYTES: usize = 100 * 1024 * 1024;

/// The types the webview shows itself (bridge.js `inline` says the same): those stay in the in-app viewer.
pub fn shows_inline(mime: &str) -> bool {
    let t = base_type(mime);
    const IMAGES: &[&str] = &["png", "jpeg", "gif", "webp", "bmp", "svg+xml", "avif", "x-icon", "vnd.microsoft.icon"];
    t.starts_with("text/") || t == "application/pdf" || t.strip_prefix("image/").is_some_and(|i| IMAGES.contains(&i))
}

fn base_type(mime: &str) -> String {
    mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// The extension a type opens with, for the types this opens at all (documents, sheets, slides, archives, media).
pub fn extension_for(mime: &str) -> Option<&'static str> {
    const MAP: &[(&str, &str)] = &[
        ("application/vnd.openxmlformats-officedocument.wordprocessingml.document", "docx"),
        ("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "xlsx"),
        ("application/vnd.openxmlformats-officedocument.presentationml.presentation", "pptx"),
        ("application/msword", "doc"),
        ("application/vnd.ms-excel", "xls"),
        ("application/vnd.ms-powerpoint", "ppt"),
        ("application/vnd.oasis.opendocument.text", "odt"),
        ("application/vnd.oasis.opendocument.spreadsheet", "ods"),
        ("application/vnd.oasis.opendocument.presentation", "odp"),
        ("application/rtf", "rtf"),
        ("application/epub+zip", "epub"),
        ("application/zip", "zip"),
        ("application/x-zip-compressed", "zip"),
        ("application/x-7z-compressed", "7z"),
        ("application/json", "json"),
        ("application/xml", "xml"),
        ("message/rfc822", "eml"),
        ("text/calendar", "ics"),
        ("text/vcard", "vcf"),
        ("image/heic", "heic"),
        ("image/heif", "heif"),
        ("image/tiff", "tif"),
        ("audio/mpeg", "mp3"),
        ("audio/mp4", "m4a"),
        ("audio/wav", "wav"),
        ("audio/ogg", "ogg"),
        ("video/mp4", "mp4"),
        ("video/webm", "webm"),
        ("video/quicktime", "mov"),
    ];
    let t = base_type(mime);
    MAP.iter().find(|(m, _)| *m == t).map(|(_, e)| *e)
}

/// The copy's name: "My Digital Well Being file.docx", then "My Digital Well Being file (2).docx" and so on within a run.
pub fn file_name(ext: &str, n: u64) -> String {
    if n <= 1 {
        format!("My Digital Well Being file.{ext}")
    } else {
        format!("My Digital Well Being file ({n}).{ext}")
    }
}

/// The confirm's words.
pub fn prompt_text(name: &str, app: Option<&str>) -> String {
    match app {
        Some(a) => format!("Open {name} in {a}?"),
        None => format!("Open {name} in its app?"),
    }
}

/// Deletes the folder and everything in it; what can't go (a file still open in its app) is left for next time.
pub fn clear(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("open-files: not all deleted: {e}");
        }
    }
}

/// Whether a vault file of this type opens outside, and with which app: its extension and this computer's default app
/// for it. Errs for a type the viewer shows, one this never opens, and one with no app here (the page then shows its own
/// viewer, rather than Windows asking which app to use).
pub fn opens_outside(kind: &str, app_for: impl Fn(&str) -> Option<String>) -> Result<(&'static str, String), String> {
    let ext = extension_for(kind).filter(|_| !shows_inline(kind)).ok_or_else(|| "no app for this type".to_string())?;
    let app = app_for(ext).ok_or_else(|| "no app for this type here".to_string())?;
    Ok((ext, app))
}

/// What marks a file as from the internet (zone 3), as a browser's download is: Office opens it in Protected View and
/// SmartScreen checks it.
pub const ZONE_IDENTIFIER: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// Writes the copy into `dir` (made if missing), with its Zone.Identifier stream on Windows.
pub fn write_copy(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(name);
    std::fs::write(&path, bytes)?;
    #[cfg(windows)]
    {
        // NTFS alternate data stream; a volume without streams (FAT) can't hold it: then the copy isn't opened
        let zone = PathBuf::from(format!("{}:Zone.Identifier", path.display()));
        if let Err(e) = std::fs::write(&zone, ZONE_IDENTIFIER) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    }
    Ok(path)
}

/// The friendly name of this computer's default app for `.ext` ("Word"), if Windows knows one.
#[cfg(windows)]
pub fn default_app(ext: &str) -> Option<String> {
    // IGNOREUNKNOWN: a type with no app is an error, not "Pick an app"
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_FRIENDLYAPPNAME};
    let assoc: Vec<u16> = format!(".{ext}").encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = [0u16; 260];
    let mut len = buf.len() as u32;
    // SAFETY: `assoc` is NUL-terminated and outlives the call; `buf` holds `len` UTF-16 units and Windows writes at most
    // that many (it returns an error otherwise).
    let hr = unsafe { AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_FRIENDLYAPPNAME, assoc.as_ptr(), std::ptr::null(), buf.as_mut_ptr(), &mut len) };
    if hr != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let name = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!name.is_empty()).then_some(name)
}
#[cfg(not(windows))]
pub fn default_app(_ext: &str) -> Option<String> {
    None
}

/// This run's folder for copies.
pub struct OpenFiles {
    pub root: PathBuf,
    pub dir: PathBuf,
    count: AtomicU64,
}

impl OpenFiles {
    /// Under the app's local data folder; whatever an earlier run left is deleted now.
    pub fn start(local_data: &Path) -> Self {
        let root = local_data.join(FOLDER);
        clear(&root);
        Self { dir: root.join(std::process::id().to_string()), root, count: AtomicU64::new(0) }
    }
    fn next_name(&self, ext: &str) -> String {
        file_name(ext, self.count.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

#[derive(Debug, Deserialize)]
pub struct FileToOpen {
    /// the Blob's type
    #[serde(rename = "type")]
    pub kind: String,
    /// base64
    pub bytes: String,
}

/// A vault file the webview can't show: confirm, then open a temporary copy in its app. Errs (and the page shows its
/// own viewer instead) when the type is one this doesn't open; a prompt the gate holds back is dropped quietly.
#[tauri::command]
pub async fn open_file(app: AppHandle, file: FileToOpen) -> Result<(), String> {
    let (ext, app_name) = opens_outside(&file.kind, default_app)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&file.bytes).map_err(|_| "not base64".to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("too large".into());
    }
    if !app.state::<crate::nav::OpenGate>().begin(&format!("file:{ext}"), Instant::now()) {
        return Ok(());
    }
    let name = app.state::<OpenFiles>().next_name(ext);
    let answer = app.clone();
    app.dialog()
        .message(prompt_text(&name, Some(&app_name)))
        .title("My Digital Well Being")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Open".to_string(), "Cancel".to_string()))
        .show(move |open| {
            answer.state::<crate::nav::OpenGate>().done(open, Instant::now());
            if !open {
                return;
            }
            let dir = answer.state::<OpenFiles>().dir.clone();
            match write_copy(&dir, &name, &bytes) {
                Ok(path) => {
                    if let Err(e) = answer.opener().open_path(path.to_string_lossy(), None::<&str>) {
                        eprintln!("open-files: opening the copy failed: {e}");
                    }
                }
                Err(e) => eprintln!("open-files: writing the copy failed: {e}"),
            }
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_webview_shows_stays_in_the_viewer() {
        for t in ["image/png", "image/jpeg", "image/svg+xml", "text/plain", "text/html; charset=utf-8", "application/pdf", "TEXT/CSV"] {
            assert!(shows_inline(t), "{t}");
            assert_eq!(extension_for(t).filter(|_| !shows_inline(t)), None, "{t}");
        }
        for t in ["image/heic", "image/tiff", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", "application/zip"] {
            assert!(!shows_inline(t), "{t}");
        }
    }

    #[test]
    fn documents_open_with_their_extension_and_nothing_runnable_does() {
        assert_eq!(extension_for("application/vnd.openxmlformats-officedocument.wordprocessingml.document"), Some("docx"));
        assert_eq!(extension_for("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet; x=1"), Some("xlsx"));
        assert_eq!(extension_for("Application/Zip"), Some("zip"));
        for t in ["application/x-msdownload", "application/octet-stream", "application/x-sh", "application/hta", "application/x-msi", "", "nonsense"] {
            assert_eq!(extension_for(t), None, "{t}");
        }
    }

    #[test]
    fn the_copy_and_the_prompt_have_plain_names() {
        assert_eq!(file_name("docx", 1), "My Digital Well Being file.docx");
        assert_eq!(file_name("docx", 3), "My Digital Well Being file (3).docx");
        assert_eq!(prompt_text("My Digital Well Being file.docx", Some("Word")), "Open My Digital Well Being file.docx in Word?");
        assert_eq!(prompt_text("My Digital Well Being file.zip", None), "Open My Digital Well Being file.zip in its app?");
    }

    #[test]
    fn copies_are_deleted_at_the_next_start() {
        let local = std::env::temp_dir().join(format!("ols-open-files-test-{}", std::process::id()));
        let first = OpenFiles::start(&local);
        let path = write_copy(&first.dir, &first.next_name("docx"), b"planted-file-bytes").unwrap();
        assert!(path.starts_with(local.join(FOLDER)));
        assert_eq!(std::fs::read(&path).unwrap(), b"planted-file-bytes");
        assert_eq!(first.next_name("docx"), "My Digital Well Being file (2).docx");
        // quit without cleaning up (a crash): the next start deletes it
        let again = OpenFiles::start(&local);
        assert!(!path.exists());
        assert!(!again.root.exists());
        // and the clean-up at quit
        write_copy(&again.dir, "x.zip", b"z").unwrap();
        clear(&again.root);
        assert!(!again.root.exists());
        let _ = std::fs::remove_dir_all(&local);
    }

    #[test]
    fn a_type_with_no_app_here_stays_in_the_viewer() {
        // PR #8 follow-up 10: no default app for the type → an error, so the page shows its own viewer (bridge.js)
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        assert_eq!(opens_outside(docx, |_| Some("Word".into())), Ok(("docx", "Word".to_string())));
        assert!(opens_outside(docx, |_| None).is_err());
        assert!(opens_outside("image/png", |_| Some("Photos".into())).is_err(), "the viewer shows it");
        assert!(opens_outside("application/x-msdownload", |_| Some("x".into())).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn the_copy_is_marked_as_from_the_internet() {
        // PR #8 follow-up 10: Mark of the Web (ZoneId=3), so Office opens it in Protected View and SmartScreen asks
        let local = std::env::temp_dir().join(format!("ols-open-files-zone-{}", std::process::id()));
        let path = write_copy(&local, "My Digital Well Being file.docx", b"planted-file-bytes").unwrap();
        let zone = std::fs::read_to_string(format!("{}:Zone.Identifier", path.display())).unwrap();
        assert!(zone.contains("[ZoneTransfer]") && zone.contains("ZoneId=3"), "{zone}");
        assert_eq!(std::fs::read(&path).unwrap(), b"planted-file-bytes");
        let _ = std::fs::remove_dir_all(&local);
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_association_is_none_not_a_crash() {
        assert_eq!(default_app("no-such-extension-ols"), None);
    }
}
