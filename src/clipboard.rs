//! The clipboard **write** seam, shared by every surface that copies (terminal
//! selections, file panes).
//!
//! It lives on its own because the interesting part isn't the write, it's the
//! Wayland detour: GPUI's in-process `write_to_clipboard` has taken the whole
//! GUI down with no Rust panic to show for it (compositor/libwayland inside the
//! call), so on Wayland we hand ownership to a `wl-copy` child instead. One
//! copy path means one place that knows that.
//!
//! Reading is deliberately not here — the only read is the terminal's
//! PRIMARY-selection paste, which has its own hang-avoidance rules and stays
//! next to the pane that uses it.

use std::io::Write;
use std::process::{Command, Stdio};

use gpui::App;

/// Bytes we're willing to hand to the compositor in one copy. Shared cap so a
/// pathological file or selection can't leave the GUI (or the clipboard owner)
/// holding unbounded data.
pub(crate) const MAX_COPY_BYTES: usize = 2 * 1024 * 1024;

/// Put `text` on the system clipboard. Returns a short "how" label for logs.
///
/// On Wayland, prefer the external `wl-copy` binary so a compositor bug can't
/// SIGSEGV the GUI process. Falls back to GPUI's in-process path (X11 / no
/// wl-copy). Panics from the GPUI path are caught; hard crashes are not.
pub(crate) fn copy_text_to_clipboard(text: &str, cx: &mut App) -> Result<&'static str, String> {
    // Wayland: never touch GPUI's in-process clipboard write if `wl-copy`
    // works. We've seen GUI deaths on ctrl+shift+c with zero Rust panic —
    // almost certainly compositor/libwayland inside `write_to_clipboard`.
    // Owning the selection via a child process keeps the crash out of seance.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        if let Some(how) = try_wl_copy(text) {
            return Ok(how);
        }
        eprintln!("[seance gui] wl-copy unavailable or failed; falling back to gpui clipboard");
    }

    let t = text.to_string();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(t));
    }));
    match r {
        Ok(()) => Ok("gpui"),
        Err(_) => Err("gpui clipboard write panicked".into()),
    }
}

/// Put a PNG shared from another window on the system clipboard. Linux:
/// `wl-copy` on Wayland, else `xclip`, both as image/png (same crash reasoning
/// as text). macOS, or neither tool: GPUI's pasteboard write.
pub(crate) fn copy_png_to_clipboard(png: Vec<u8>, cx: &mut App) -> Result<&'static str, String> {
    if cfg!(target_os = "linux") {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && spawn_feed("wl-copy", &["--type", "image/png"], &png)
        {
            return Ok("wl-copy");
        }
        if spawn_feed(
            "xclip",
            &["-selection", "clipboard", "-t", "image/png"],
            &png,
        ) {
            return Ok("xclip");
        }
    }
    let item = gpui::ClipboardItem {
        entries: vec![gpui::ClipboardEntry::Image(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            png,
        ))],
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cx.write_to_clipboard(item)))
        .map(|()| "gpui")
        .map_err(|_| "gpui clipboard write panicked".into())
}

/// A clipboard image as the PNG a shared copy carries: a PNG as is, anything
/// else (the Mac pasteboard's TIFF) converted. Err says why it isn't shared.
pub(crate) fn shareable_png(format: gpui::ImageFormat, bytes: &[u8]) -> Result<Vec<u8>, String> {
    let png = if format == gpui::ImageFormat::Png {
        bytes.to_vec()
    } else {
        let img =
            image::load_from_memory(bytes).map_err(|e| format!("can't read the image: {e}"))?;
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .map_err(|e| format!("can't convert the image: {e}"))?;
        out.into_inner()
    };
    let cap = seance_core::clipshare::MAX_SHARED_IMAGE_BYTES;
    if png.len() > cap {
        return Err(format!(
            "image not shared: {:.1} MB is over the {} MB cap",
            png.len() as f64 / (1024. * 1024.),
            cap / (1024 * 1024)
        ));
    }
    Ok(png)
}

/// Trim `text` to [`MAX_COPY_BYTES`] on a char boundary, marking the cut so a
/// truncated paste can't pass for the whole thing. Returns true if it cut.
pub(crate) fn cap_copy_len(text: &mut String) -> bool {
    if text.len() <= MAX_COPY_BYTES {
        return false;
    }
    // Back up to a char boundary first: truncate itself panics mid-char.
    let mut end = MAX_COPY_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n… [truncated]");
    true
}

/// Spawn `wl-copy` with the text on stdin. Does not wait for exit (wl-copy
/// often stays alive as the clipboard owner until replaced); a side thread
/// reaps the child to avoid zombies.
fn try_wl_copy(text: &str) -> Option<&'static str> {
    // Clipboard (Ctrl+C / Ctrl+V path).
    if !spawn_wl_copy(text, false) {
        return None;
    }
    // Primary selection too — middle-click paste after a mouse-drag select.
    let _ = spawn_wl_copy(text, true);
    Some("wl-copy")
}

fn spawn_wl_copy(text: &str, primary: bool) -> bool {
    let args: &[&str] = if primary { &["--primary"] } else { &[] };
    spawn_feed("wl-copy", args, text.as_bytes())
}

/// Spawn a clipboard owner (`wl-copy`, `xclip`) with `bytes` on stdin.
fn spawn_feed(prog: &str, args: &[&str], bytes: &[u8]) -> bool {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    // --foreground keeps it simple for small pastes in some versions; we still
    // don't wait. Prefer default (background) ownership behavior of wl-clipboard.
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(bytes).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }
        // Close stdin so wl-copy knows the payload is complete.
        drop(stdin);
    }
    // Reap in the background — wl-copy may exit immediately or linger as owner.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    true
}

/// "copied · 40 chars · 3 lines" — the toast every copy surface shows. Lines
/// are only mentioned when there's more than one (a path is one line).
pub(crate) fn copied_toast(text: &str) -> String {
    let chars = text.chars().count();
    let lines = text.lines().count().max(1);
    if lines > 1 {
        format!("copied · {chars} chars · {lines} lines")
    } else {
        format!("copied · {chars} chars")
    }
}

/// How recent a clipboard image must be for a pressed copy to share it, so a
/// stray Cmd+C doesn't re-send an old screenshot to the other machines.
const FRESH_IMAGE: std::time::Duration = std::time::Duration::from_secs(120);

/// Whether a clipboard image may be shared now. macOS: only one copied in the
/// last 2 minutes, timed by the pasteboard's change counter (never its
/// contents). Elsewhere there's no cheap timestamp, so only an image that
/// differs from the last one shared.
pub(crate) fn image_may_share(bytes: &[u8]) -> Result<(), &'static str> {
    #[cfg(target_os = "macos")]
    {
        let _ = bytes;
        mac_pasteboard::check_now();
        if copied_recently(mac_pasteboard::changed_at(), std::time::SystemTime::now()) {
            Ok(())
        } else {
            Err("image not shared: copied over 2 min ago")
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::hash::{Hash, Hasher};
        static LAST: std::sync::Mutex<Option<u64>> = std::sync::Mutex::new(None);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut h);
        let hash = Some(h.finish());
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last == hash {
            return Err("image not shared: same image as last time");
        }
        *last = hash;
        Ok(())
    }
}

/// An image whose copy time is unknown (copied before Seance started) counts
/// as old. Wall-clock time, since `Instant` on macOS stops while the Mac
/// sleeps; a clock set back past the copy also counts as old.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn copied_recently(changed_at: Option<std::time::SystemTime>, now: std::time::SystemTime) -> bool {
    changed_at.is_some_and(|t| now.duration_since(t).is_ok_and(|age| age <= FRESH_IMAGE))
}

/// Start timing pasteboard changes (macOS; a no-op elsewhere). Safe to call
/// from every terminal view; only the first call starts the watch.
pub(crate) fn watch_clipboard_age() {
    #[cfg(target_os = "macos")]
    mac_pasteboard::watch();
}

/// Reads only `[NSPasteboard generalPasteboard].changeCount`, once a second
/// and on a pressed copy, and stamps the time it last moved. Raw objc calls,
/// as in desktop_notify.rs.
#[cfg(target_os = "macos")]
mod mac_pasteboard {
    use std::ffi::c_void;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};

    type Id = *mut c_void;
    type Sel = *const c_void;

    #[link(name = "AppKit", kind = "framework")]
    extern "C" {}

    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const std::ffi::c_char) -> Id;
        fn sel_registerName(name: *const std::ffi::c_char) -> Sel;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    /// (last change count seen, when it last moved; None until a move is seen).
    static SEEN: Mutex<Option<(isize, Option<SystemTime>)>> = Mutex::new(None);

    pub(super) fn watch() {
        static START: std::sync::Once = std::sync::Once::new();
        START.call_once(|| {
            check_now();
            let _ = std::thread::Builder::new()
                .name("pasteboard-age".into())
                .spawn(|| loop {
                    std::thread::sleep(Duration::from_secs(1));
                    check_now();
                });
        });
    }

    pub(super) fn check_now() {
        let Some(count) = change_count() else { return };
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        match *seen {
            Some((c, _)) if c == count => {}
            Some(_) => *seen = Some((count, Some(SystemTime::now()))),
            None => *seen = Some((count, None)),
        }
    }

    pub(super) fn changed_at() -> Option<SystemTime> {
        SEEN.lock()
            .unwrap_or_else(|e| e.into_inner())
            .and_then(|(_, at)| at)
    }

    fn change_count() -> Option<isize> {
        unsafe {
            let class = objc_getClass(c"NSPasteboard".as_ptr());
            if class.is_null() {
                return None;
            }
            let send_id: unsafe extern "C" fn(Id, Sel) -> Id =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_int: unsafe extern "C" fn(Id, Sel) -> isize =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let pool = objc_autoreleasePoolPush();
            let board = send_id(class, sel_registerName(c"generalPasteboard".as_ptr()));
            let count = (!board.is_null())
                .then(|| send_int(board, sel_registerName(c"changeCount".as_ptr())));
            objc_autoreleasePoolPop(pool);
            count
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clipboard_image_is_shared_only_within_two_minutes_of_its_copy() {
        let t = std::time::SystemTime::now();
        let at = |secs| t + std::time::Duration::from_secs(secs);
        assert!(copied_recently(Some(t), at(0)));
        assert!(copied_recently(Some(t), at(120)));
        assert!(!copied_recently(Some(t), at(121)));
        assert!(
            !copied_recently(Some(at(10)), t),
            "clock set back past the copy"
        );
        assert!(
            !copied_recently(None, at(0)),
            "copied before Seance started"
        );
    }

    #[test]
    fn a_tiff_is_shared_as_png_and_a_png_as_is() {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([200, 10, 10, 255]));
        let mut tiff = std::io::Cursor::new(Vec::new());
        img.write_to(&mut tiff, image::ImageFormat::Tiff).unwrap();
        let png = shareable_png(gpui::ImageFormat::Tiff, tiff.get_ref()).unwrap();
        let back = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
        assert_eq!(back.to_rgba8(), img);
        assert_eq!(shareable_png(gpui::ImageFormat::Png, &png).unwrap(), png);
        assert!(shareable_png(gpui::ImageFormat::Tiff, b"not an image").is_err());
    }

    #[test]
    fn an_image_over_ten_mb_is_not_shared() {
        let cap = seance_core::clipshare::MAX_SHARED_IMAGE_BYTES;
        assert!(shareable_png(gpui::ImageFormat::Png, &vec![0; cap]).is_ok());
        let err = shareable_png(gpui::ImageFormat::Png, &vec![0; cap + 1]).unwrap_err();
        assert!(err.contains("over the 10 MB cap"), "{err}");
    }

    #[test]
    fn a_one_line_copy_doesnt_talk_about_lines() {
        assert_eq!(copied_toast("/home/zack/notes.md"), "copied · 19 chars");
    }

    #[test]
    fn a_document_reports_its_line_count() {
        assert_eq!(
            copied_toast("# hi\n\nbody\n"),
            "copied · 11 chars · 3 lines"
        );
    }

    #[test]
    fn an_empty_copy_still_counts_as_one_line() {
        assert_eq!(copied_toast(""), "copied · 0 chars");
    }

    #[test]
    fn a_short_copy_is_left_alone() {
        let mut s = "small".to_string();
        assert!(!cap_copy_len(&mut s));
        assert_eq!(s, "small");
    }

    #[test]
    fn an_oversized_copy_is_cut_on_a_char_boundary_and_says_so() {
        // Multi-byte chars straddling the cap: truncation must not split one.
        let mut s = "é".repeat(MAX_COPY_BYTES);
        assert!(cap_copy_len(&mut s));
        assert!(s.ends_with("\n… [truncated]"));
        // Still valid UTF-8 by construction (String), and we didn't grow.
        assert!(s.len() <= MAX_COPY_BYTES + "\n… [truncated]".len());
    }
}
