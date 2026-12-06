//! Undo close, window side: the corner card that follows a closed pane for ten
//! minutes (Dismiss or Reopen). The daemon owns what can come back; this only
//! shows the offer and asks for it.

use std::time::{Duration, Instant};

use gpui::{div, prelude::*, px, Context};
use gpui_component::StyledExt as _;

use super::SeanceApp;
use crate::theme::SeancePalette;
use seance_core::undo::UNDO_WINDOW_MS;

/// The undo card's height plus the gap above it, as measured in the offscreen render.
const UNDO_CARD_STACK_PX: f32 = 142.;

pub(super) struct UndoCard {
    slug: String,
    label: String,
    /// When the card first showed; the clock counts from here.
    since: Instant,
    /// Dismiss hides the card; the daemon still holds the pane for its window.
    hidden: bool,
}

#[derive(Default)]
pub(super) struct Undo {
    card: Option<UndoCard>,
    ticking: bool,
}

impl SeanceApp {
    pub(super) fn undo_closed(&mut self, slug: String, label: String, cx: &mut Context<Self>) {
        self.undo.card = Some(UndoCard {
            slug,
            label,
            since: Instant::now(),
            hidden: false,
        });
        self.undo_tick_loop(cx);
        cx.notify();
    }

    /// The pane is back (from here or another window) or can no longer come back.
    pub(super) fn undo_gone(&mut self, slug: &str, cx: &mut Context<Self>) {
        if self.undo.card.as_ref().is_some_and(|c| c.slug == slug) {
            self.undo.card = None;
            cx.notify();
        }
    }

    /// Re-render once a second so the time left counts down, until the card ends.
    fn undo_tick_loop(&mut self, cx: &mut Context<Self>) {
        if self.undo.ticking {
            return;
        }
        self.undo.ticking = true;
        cx.spawn(async move |this: gpui::WeakEntity<Self>, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let Ok(more) = this.update(cx, |this, cx| {
                let live = this
                    .undo
                    .card
                    .as_ref()
                    .is_some_and(|c| (c.since.elapsed().as_millis() as u64) < UNDO_WINDOW_MS);
                if !live {
                    this.undo.card = None;
                    this.undo.ticking = false;
                }
                cx.notify();
                live
            }) else {
                return;
            };
            if !more {
                return;
            }
        })
        .detach();
    }

    /// Where the sign-in cards sit in the bottom-right corner: 16px up, or
    /// above the undo card when it is showing, so the two stack.
    pub(super) fn corner_bottom(&self) -> gpui::Pixels {
        let undo_up = self.undo.card.as_ref().is_some_and(|c| !c.hidden);
        px(16. + if undo_up { UNDO_CARD_STACK_PX } else { 0. })
    }

    pub(super) fn render_undo(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let card = self.undo.card.as_ref().filter(|c| !c.hidden)?;
        let slug = card.slug.clone();
        let left = seance_core::undo::time_left(0, card.since.elapsed().as_millis() as u64);
        Some(
            div()
                .absolute()
                .bottom_4()
                .right_4()
                .child(undo_card_el(
                    &card.label,
                    &left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(c) = this.undo.card.as_mut() {
                            c.hidden = true;
                        }
                        cx.notify();
                    }),
                    cx.listener(move |this, _, _, cx| {
                        let _ = this.client.reopen_closed(&slug);
                        this.undo.card = None;
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        )
    }
}

/// The card itself, apart from the app so the offscreen render can draw the real thing.
pub(crate) fn undo_card_el(
    label: &str,
    left: &str,
    on_dismiss: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    on_reopen: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("undo-card")
        .w(px(340.))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(SeancePalette::flame_dim())
        .bg(SeancePalette::bg_elevated())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().size(px(7.)).rounded_full().bg(SeancePalette::flame()))
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(SeancePalette::text())
                        .child(format!("Closed {label}")),
                ),
        )
        .child(div().text_xs().text_color(SeancePalette::text_dim()).child(
            "Reopen it in the next 10 minutes to get it back in the same spot, same folder.",
        ))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(SeancePalette::text_faint())
                        .child(format!("{left} left")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            div()
                                .id("undo-dismiss")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .cursor_pointer()
                                .text_color(SeancePalette::text_dim())
                                .hover(|s| s.bg(SeancePalette::border()))
                                .child("Dismiss")
                                .on_click(on_dismiss),
                        )
                        .child(
                            div()
                                .id("undo-reopen")
                                .px_3()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .font_semibold()
                                .cursor_pointer()
                                .bg(SeancePalette::flame())
                                .text_color(SeancePalette::bg())
                                .hover(|s| s.bg(SeancePalette::flame_dim()))
                                .child("Reopen")
                                .on_click(on_reopen),
                        ),
                ),
        )
}
