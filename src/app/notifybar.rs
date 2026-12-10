//! The "Notifications are off for Seance" bar: shown only while the Mac has
//! Seance's notifications switched off. Dismiss hides it until next launch.

use gpui::{div, prelude::*, px, Context};
use gpui_component::StyledExt as _;

use crate::theme::SeancePalette;

use super::SeanceApp;

/// The strip the bar sits in: pinned to the window's bottom edge, full width,
/// over whatever view is showing.
fn bar_shell() -> gpui::Stateful<gpui::Div> {
    div()
        .id("notify-off-bar")
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .p_2()
}

impl SeanceApp {
    /// Re-read the Mac's notification switch for Seance every half minute, so
    /// the "off" bar follows a change made in System Settings.
    pub(super) fn start_notify_watch(&mut self, cx: &mut Context<Self>) {
        if !crate::mac_notify::available() {
            return;
        }
        cx.spawn(async move |this, cx| loop {
            crate::mac_notify::refresh();
            cx.background_executor()
                .timer(std::time::Duration::from_secs(30))
                .await;
            let Some(this) = this.upgrade() else { break };
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// "Notifications are off for Seance": a bar like Update ready, shown only
    /// while the Mac has them switched off. Dismiss hides it until next launch.
    pub(super) fn render_notify_off_bar(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let denied = crate::mac_notify::authorization() == Some(crate::mac_notify::Auth::Denied);
        if !notify_off_shows(denied, self.notify_dismissed) {
            return None;
        }
        let button = |id: &'static str, label: &'static str, accent: bool| {
            div()
                .id(id)
                .flex_none()
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .bg(SeancePalette::surface())
                .text_color(if accent {
                    SeancePalette::flame()
                } else {
                    SeancePalette::text_dim()
                })
                .hover(|s| s.bg(SeancePalette::border()))
                .child(label)
        };
        Some(
            bar_shell()
                .child(
                    div()
                        .max_w(px(640.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(SeancePalette::flame_dim())
                        .bg(SeancePalette::bg_elevated())
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(SeancePalette::text())
                                        .child("Notifications are off for Seance"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(SeancePalette::text_dim())
                                        .child("You won't see banners when a pane needs you."),
                                ),
                        )
                        .child(
                            button("notify-open", "Open Notification Settings", true)
                                .on_click(|_, _, _| crate::mac_notify::open_settings()),
                        )
                        .child(
                            button("notify-dismiss", "Dismiss", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.notify_dismissed = true;
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// The bar shows only while the Mac has notifications off and the owner
/// hasn't dismissed it this launch.
fn notify_off_shows(denied: bool, dismissed: bool) -> bool {
    denied && !dismissed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notify_off_bar_shows_only_while_denied_and_not_dismissed() {
        assert!(notify_off_shows(true, false));
        assert!(
            !notify_off_shows(false, false),
            "allowed or unknown: no bar"
        );
        assert!(!notify_off_shows(true, true), "Dismiss hides it");
    }
}
