//! The find bar under a pane's title strip (cmd+f): query, "2 of 3", case,
//! previous, next, close. Plain data in, so the offscreen render draws the same
//! element the live app does.

use gpui::{div, prelude::*, px, AnyElement, ClickEvent, IntoElement, Window};

use gpui_component::input::Input;

use super::SeanceApp;
use crate::pane::Pane;
use crate::theme::SeancePalette;

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static>;

/// `query` is the text box (the live app passes its `Input`). `status` is
/// "2 of 3", or "No matches" / "" when there is nothing to count.
pub(crate) fn find_bar_el(
    query: AnyElement,
    status: &str,
    case_on: bool,
    on_case: OnClick,
    on_prev: OnClick,
    on_next: OnClick,
    on_close: OnClick,
) -> impl IntoElement {
    let button = |id: &'static str, label: &'static str, on: bool, f: OnClick| {
        div()
            .id(id)
            .px_1p5()
            .text_sm()
            .cursor_pointer()
            .text_color(if on {
                SeancePalette::flame()
            } else {
                SeancePalette::text_dim()
            })
            .hover(|s| s.text_color(SeancePalette::text()))
            .child(label)
            .on_click(move |e, w, c| f(e, w, c))
    };
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(36.))
        .px_2()
        .bg(SeancePalette::surface())
        .border_b_1()
        .border_color(SeancePalette::border())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(26.))
                .px_2()
                .flex()
                .items_center()
                .rounded_lg()
                .border_1()
                .border_color(SeancePalette::flame_dim())
                .bg(SeancePalette::bg())
                .text_sm()
                .text_color(SeancePalette::text())
                .child(query),
        )
        .child(
            div()
                .text_sm()
                .text_color(SeancePalette::text_dim())
                .child(status.to_string()),
        )
        .child(button("find-case", "Aa", case_on, on_case))
        .child(button("find-prev", "↑", false, on_prev))
        .child(button("find-next", "↓", false, on_next))
        .child(button("find-close", "✕", false, on_close))
}

/// The bar for `pane` when its find is open: the live query box and listeners.
pub(super) fn pane_find_bar(pane: &Pane, cx: &gpui::Context<SeanceApp>) -> Option<AnyElement> {
    let term = pane.remote_terminal()?.clone();
    let f = &term.read(cx).find;
    let input = f.input.clone().filter(|_| f.open)?;
    let status = match (f.query.is_empty(), f.total) {
        (true, _) => String::new(),
        (false, 0) => "No matches".to_string(),
        (false, n) => format!("{} of {n}", f.current + 1),
    };
    let case_on = f.case;
    let act = |cx: &gpui::Context<SeanceApp>,
               term: gpui::Entity<crate::remote_term::RemoteTerminal>,
               what: u8|
     -> OnClick {
        Box::new(cx.listener(move |this, _, window, cx| {
            term.update(cx, |t, cx| match what {
                0 => t.find_toggle_case(cx),
                1 => t.find_step(false, cx),
                2 => t.find_step(true, cx),
                _ => t.find_close(cx),
            });
            if what == 3 {
                this.restore_keyboard_focus(window, cx);
            }
        }))
    };
    let esc_term = term.clone();
    Some(
        div()
            .capture_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        esc_term.update(cx, |t, cx| t.find_close(cx));
                        this.restore_keyboard_focus(window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(find_bar_el(
                Input::new(&input).into_any_element(),
                &status,
                case_on,
                act(cx, term.clone(), 0),
                act(cx, term.clone(), 1),
                act(cx, term.clone(), 2),
                act(cx, term, 3),
            ))
            .into_any_element(),
    )
}
