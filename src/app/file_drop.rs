//! Drop a file on a pane: it is copied to the pane's machine, into
//! `~/seance-drops`, through the daemon's fs bridge, and its path is typed at
//! the prompt without Enter. While a file is dragged over a pane, the pane dims
//! under a flame frame and says where the file is going.

use std::path::PathBuf;
use std::time::Duration;

use gpui::{div, prelude::*, px, Context, ExternalPaths, Pixels, Point};

use crate::theme::SeancePalette;

use super::SeanceApp;

pub(super) const DROPS: &str = "~/seance-drops";

/// A drag of files from Finder over a pane.
#[derive(Clone)]
pub(super) struct DropHover {
    pub slug: String,
    pub paths: Vec<PathBuf>,
    /// Pointer position inside the pane, for the file chip.
    pub at: Point<Pixels>,
}

/// `name`, or `name-2.ext`, `name-3.ext`… when that one is taken.
pub(super) fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (2..)
        .map(|n| format!("{stem}-{n}{ext}"))
        .find(|n| !taken(n))
        .unwrap()
}

/// Paths as typed at a prompt: anything a shell would split or expand gets a
/// backslash, the `~/` stays bare so it expands, and a space follows. Control
/// characters are dropped, so a crafted name can't type ctrl-c or an escape.
pub(super) fn typed(paths: &[String]) -> String {
    let esc = |p: &str| {
        let (home, rest) = p.strip_prefix("~/").map_or(("", p), |r| ("~/", r));
        let mut out = home.to_string();
        for c in rest.chars().filter(|c| !c.is_control()) {
            if c.is_whitespace() || "\\'\"$`!*?[](){}&;|<>#~".contains(c) {
                out.push('\\');
            }
            out.push(c);
        }
        out
    };
    let mut s = paths.iter().map(|p| esc(p)).collect::<Vec<_>>().join(" ");
    s.push(' ');
    s
}

/// "Drop to send map-legend.png to the XPS", or "3 files".
pub(super) fn drop_title(names: &[String], machine: &str) -> String {
    let what = match names {
        [one] => one.clone(),
        many => format!("{} files", many.len()),
    };
    format!("Drop to send {what} to the {machine}")
}

/// "412 KB", "3.1 MB".
pub(super) fn size_label(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{} KB", b.div_ceil(1024)),
        b => format!("{:.1} MB", b as f64 / (1024. * 1024.)),
    }
}

/// The name a dropped file lands under, without control characters, so the
/// typed path matches the file on disk.
fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| {
            n.to_string_lossy()
                .chars()
                .filter(|c| !c.is_control())
                .collect()
        })
        .unwrap_or_default()
}

/// The dimmed pane with its flame frame, the file chip at the pointer and the
/// two lines that say what a drop does.
pub(super) fn overlay(hover: &DropHover, machine: &str) -> gpui::AnyElement {
    let names: Vec<String> = hover.paths.iter().map(|p| file_name(p)).collect();
    let size = hover
        .paths
        .first()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| size_label(m.len()))
        .unwrap_or_default();
    let chip = format!("🖼 {} · {size}", names.first().cloned().unwrap_or_default());
    div()
        .absolute()
        .inset_0()
        .border_4()
        .border_color(SeancePalette::flame())
        .bg(gpui::black().opacity(0.6))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_3()
        .child(
            div()
                .text_lg()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(SeancePalette::text())
                .child(drop_title(&names, machine)),
        )
        .child(
            div()
                .text_sm()
                .text_color(SeancePalette::text_dim())
                .child(format!(
                    "Saved in {DROPS}, then its path is typed at the prompt"
                )),
        )
        .child(
            div()
                .absolute()
                .left(hover.at.x + px(16.))
                .top(hover.at.y - px(14.))
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(SeancePalette::flame())
                .bg(SeancePalette::bg_elevated())
                .text_sm()
                .text_color(SeancePalette::text())
                .child(chip),
        )
        .into_any_element()
}

impl SeanceApp {
    pub(super) fn drop_arg(&self, slug: &str, cx: &Context<Self>) -> Option<DropHover> {
        self.drop_hover
            .as_ref()
            .filter(|h| h.slug == slug && cx.has_active_drag())
            .cloned()
    }

    pub(super) fn drag_files_over(
        &mut self,
        slug: &str,
        paths: Vec<PathBuf>,
        at: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let next = at.map(|at| DropHover {
            slug: slug.to_string(),
            paths,
            at,
        });
        let was_here = self.drop_hover.as_ref().is_some_and(|h| h.slug == slug);
        if next.is_some() || was_here {
            self.drop_hover = next;
            cx.notify();
        }
    }

    /// Copy each file to the pane's machine, then type the paths, off the UI
    /// thread: a big file is a big base64 write.
    pub(super) fn drop_files(&mut self, slug: &str, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.drop_hover = None;
        cx.notify();
        let files = paths.paths().to_vec();
        let client = std::sync::Arc::clone(&self.client);
        let slug = slug.to_string();
        let send = cx.background_executor().spawn(async move {
            let mut landed = Vec::new();
            // "notes.rs: can't send .rs files", one per file left behind.
            let mut skipped = Vec::new();
            for f in files {
                let mut skip = |why: String| skipped.push(format!("{}: {why}", file_name(&f)));
                if let Err(e) = crate::chat_api::check_upload(&f) {
                    skip(e.to_string());
                    continue;
                }
                let bytes = match std::fs::read(&f) {
                    Ok(b) => b,
                    Err(e) => {
                        skip(e.to_string());
                        continue;
                    }
                };
                // A name we couldn't check isn't assumed free: that file
                // is skipped rather than risk replacing an earlier drop.
                let unchecked = std::cell::Cell::new(false);
                let name = free_name(&file_name(&f), |n| {
                    client
                        .fs_call(
                            crate::runtime::protocol::FsOp::Stat {
                                path: format!("{DROPS}/{n}"),
                            },
                            Duration::from_secs(5),
                        )
                        .map(|v| v["exists"] == true)
                        .unwrap_or_else(|_| {
                            unchecked.set(true);
                            false
                        })
                });
                if unchecked.get() {
                    skip(format!("couldn't check {DROPS}"));
                    continue;
                }
                let path = format!("{DROPS}/{name}");
                let wrote = client.fs_call(
                    crate::runtime::protocol::FsOp::Write {
                        path: path.clone(),
                        contents_b64: base64::Engine::encode(
                            &base64::engine::general_purpose::STANDARD,
                            &bytes,
                        ),
                    },
                    Duration::from_secs(120),
                );
                match wrote {
                    Ok(_) => landed.push(path),
                    Err(e) => skip(e.to_string()),
                }
            }
            if !landed.is_empty() {
                let _ = client.inject(&slug, &typed(&landed), false);
            }
            skipped
        });
        cx.spawn(async move |this, cx| {
            let skipped = send.await;
            if let (false, Some(this)) = (skipped.is_empty(), this.upgrade()) {
                this.update(cx, |app: &mut SeanceApp, cx| {
                    app.pending_toast = Some(format!("Not sent: {}", skipped.join("; ")));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_name_gets_the_next_number() {
        let taken = ["a.png", "a-2.png", "notes"];
        let t = |n: &str| taken.contains(&n);
        assert_eq!(free_name("b.png", t), "b.png");
        assert_eq!(free_name("a.png", t), "a-3.png");
        assert_eq!(free_name("notes", t), "notes-2");
        assert_eq!(free_name(".env", |n| n == ".env"), ".env-2");
    }

    #[test]
    fn typed_paths_escape_what_a_shell_would_split() {
        assert_eq!(
            typed(&["~/seance-drops/map-legend.png".into()]),
            "~/seance-drops/map-legend.png "
        );
        assert_eq!(
            typed(&[
                "~/seance-drops/Screen Shot (2).png".into(),
                "~/seance-drops/a$b".into()
            ]),
            "~/seance-drops/Screen\\ Shot\\ \\(2\\).png ~/seance-drops/a\\$b "
        );
    }

    #[test]
    fn typed_paths_drop_control_characters() {
        assert_eq!(
            typed(&["~/seance-drops/a\u{3}b\u{1b}[2J\nc.png".into()]),
            "~/seance-drops/ab\\[2Jc.png "
        );
        assert_eq!(
            file_name(std::path::Path::new("/tmp/a\u{3}b\u{1b}[2J.png")),
            "ab[2J.png"
        );
    }

    #[test]
    fn the_overlay_names_the_file_or_counts_them() {
        assert_eq!(
            drop_title(&["map-legend.png".into()], "XPS"),
            "Drop to send map-legend.png to the XPS"
        );
        assert_eq!(
            drop_title(&["a".into(), "b".into()], "Mac"),
            "Drop to send 2 files to the Mac"
        );
        assert_eq!(size_label(421_888), "412 KB");
        assert_eq!(size_label(3_250_000), "3.1 MB");
    }
}
