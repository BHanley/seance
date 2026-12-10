//! The week list in Chat: the "This week" row under PRs in flight, the list
//! it opens in the thread's place, and Handle it's "Hand it to" menu. The
//! list and menu are drawn from the week data alone (no app state), so they
//! render headless too. Every button is a call to Invoke (`week_act`).

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, App, ClickEvent, Context,
    FontWeight, Pixels, Point, SharedString, Window,
};

use gpui_component::WindowExt as _;

use crate::carve::{self, Cut, Stock};
use crate::chat_api::{self, CircleRow, Week, WeekItem};
use crate::theme::SeancePalette;

use super::super::{sprite, SeanceApp};
use super::{pinned_icon, pr_dot, toast};

/// The row shows when there is a list, or to say it can't be had.
pub(super) fn shows(w: Option<&Week>) -> bool {
    w.is_some_and(|w| !w.ok || !w.sections.is_empty())
}

/// An acted row goes at once; the refetch that follows has the server's word.
pub(super) fn remove_item(w: &mut Week, key: &str) {
    for s in &mut w.sections {
        if let Some(i) = s.items.iter().position(|it| it.key == key) {
            let it = s.items.remove(i);
            w.open = w.open.saturating_sub(1);
            if it.state.as_deref() == Some("now") {
                w.today = w.today.saturating_sub(1);
            }
        }
    }
    w.sections.retain(|s| !s.items.is_empty());
}

fn find_item<'a>(w: &'a Week, key: &str) -> Option<&'a WeekItem> {
    w.sections
        .iter()
        .flat_map(|s| &s.items)
        .find(|it| it.key == key)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HandTarget {
    pub(super) ws: String,
    pub(super) name: String,
    pub(super) suggested: bool,
}

/// "Hand it to": the item's own circle first, then Front Desk and Product
/// Management, each once, and only circles in the list (as the phone does).
/// A circle the other hub holds is listed here as `m~<slug>`, so a slug
/// matches that row too.
pub(super) fn hand_targets(circle: Option<&str>, circles: &[CircleRow]) -> Vec<HandTarget> {
    let find = |ws: &str, fallback: &str| {
        let row = circles
            .iter()
            .find(|c| c.ws == ws)
            .or_else(|| circles.iter().find(|c| c.ws.strip_prefix("m~") == Some(ws)))?;
        Some(HandTarget {
            ws: row.ws.clone(),
            name: Some(row.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| fallback.to_string()),
            suggested: false,
        })
    };
    let mut out: Vec<HandTarget> = circle
        .and_then(|c| find(c, c))
        .map(|t| HandTarget {
            suggested: true,
            ..t
        })
        .into_iter()
        .collect();
    for (ws, name) in [
        ("main", "Front Desk"),
        ("product-management", "Product Management"),
    ] {
        if let Some(t) = find(ws, name).filter(|t| !out.iter().any(|o| o.ws == t.ws)) {
            out.push(t);
        }
    }
    out
}

/// A fetched list against the acts in flight: a key still in it is taken
/// out again; a list fetched after the act was sent that lacks it ends the
/// wait. A fetch from before the act never ends it.
pub(super) fn settle(pending: &mut HashMap<String, Instant>, w: &mut Week, fetched: Instant) {
    pending.retain(|key, sent| {
        if find_item(w, key).is_some() {
            remove_item(w, key);
            true
        } else {
            fetched < *sent
        }
    });
}

/// What a click in the list or menu asks for.
#[derive(Clone, Debug)]
pub(super) enum Click {
    Act {
        key: String,
        act: &'static str,
        option: Option<String>,
    },
    Menu {
        key: String,
        at: Point<Pixels>,
    },
    HandTo {
        key: String,
        ws: String,
        name: String,
    },
    NewCircle {
        key: String,
    },
    CloseMenu,
}

pub(super) type OnClick = Rc<dyn Fn(Click, &mut Window, &mut App)>;

/// "Mon Dec 7, 8:20 AM" as the mock words it: "Mon 8:20 AM".
fn short_updated(s: &str) -> String {
    match (s.split_whitespace().next(), s.split_once(", ")) {
        (Some(day), Some((_, time))) => format!("{day} {time}"),
        _ => s.to_string(),
    }
}

/// The pinned icon beside "PRs in flight"; its open count as the badge.
pub(super) fn week_row(w: &Week, on: bool) -> gpui::Stateful<gpui::Div> {
    let snip = if w.ok {
        w.summary.clone()
    } else {
        "week unavailable".to_string()
    };
    pinned_icon(
        "chat-week-row",
        on,
        sprite::render_cal_icon(2.),
        div().when(w.ok, |d| d.child(w.open.to_string())),
        format!("This week · {snip}"),
    )
}

fn chip(id: String, label: &'static str, on: &OnClick, click: Click) -> AnyElement {
    let on = on.clone();
    carve::plate(
        div().id(SharedString::from(id)),
        SeancePalette::surface(),
        Stock::Sm,
        Cut::Control,
    )
    .flex_none()
    .px_2()
    .py_0p5()
    .when(!carve::on(), |d| {
        d.border_1().border_color(SeancePalette::border())
    })
    .map(|d| carve::bg(d, SeancePalette::surface()))
    .text_xs()
    .text_color(SeancePalette::text_dim())
    .cursor_pointer()
    .on_click(move |_, window, cx| on(click.clone(), window, cx))
    .child(label)
    .into_any_element()
}

fn controls(it: &WeekItem, open: bool, on: &OnClick) -> gpui::Div {
    let key = &it.key;
    let act = |act| Click::Act {
        key: key.clone(),
        act,
        option: None,
    };
    let drop = {
        let (on, click) = (on.clone(), act("drop"));
        div()
            .id(SharedString::from(format!("wk-drop-{key}")))
            .flex_none()
            .px_1()
            .text_xs()
            .text_color(SeancePalette::text_faint())
            .cursor_pointer()
            .hover(|s| s.text_color(SeancePalette::text()))
            .on_click(move |_, window, cx| on(click.clone(), window, cx))
            .child("Drop")
    };
    let handle = {
        let (on, key) = (on.clone(), key.clone());
        let fill = if open {
            SeancePalette::flame_dim()
        } else {
            SeancePalette::flame()
        };
        carve::plate(
            div().id(SharedString::from(format!("wk-handle-{key}"))),
            SeancePalette::flame(),
            Stock::Sm,
            Cut::Control,
        )
        .flex_none()
        .px_2()
        .py_0p5()
        .map(|d| carve::bg(d, fill))
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(SeancePalette::bg())
        .cursor_pointer()
        .on_click(move |ev: &ClickEvent, window, cx| {
            let at = ev.position();
            on(
                Click::Menu {
                    key: key.clone(),
                    at,
                },
                window,
                cx,
            )
        })
        .child("Handle it ›")
    };
    let row = div().flex_none().flex().items_center().gap_1p5();
    let done = chip(format!("wk-done-{key}"), "✓ Done", on, act("done"));
    if it.meeting {
        row.child(done).child(drop)
    } else if !it.options.is_empty() {
        row.child(drop).child(handle)
    } else {
        row.child(done).child(drop).child(handle)
    }
}

/// A decision's options, in the look of a lead's choice pills.
fn options(it: &WeekItem, on: &OnClick) -> gpui::Div {
    div()
        .pt_1()
        .flex()
        .flex_wrap()
        .gap_2()
        .children(it.options.iter().enumerate().map(|(i, o)| {
            let lead = i == 0;
            let fill = if lead {
                SeancePalette::violet().opacity(0.14)
            } else {
                SeancePalette::surface()
            };
            let (on, click) = (
                on.clone(),
                Click::Act {
                    key: it.key.clone(),
                    act: "decide",
                    option: Some(o.clone()),
                },
            );
            carve::plate(
                div().id(SharedString::from(format!("wk-opt-{}-{i}", it.key))),
                if carve::slick() {
                    fill
                } else {
                    SeancePalette::surface()
                },
                Stock::Full,
                Cut::Control,
            )
            .px_3()
            .py_1()
            .text_sm()
            .flex_none()
            .whitespace_nowrap()
            .when(!carve::slick(), |d| {
                d.border_1().border_color(if lead {
                    SeancePalette::violet()
                } else {
                    SeancePalette::border()
                })
            })
            .text_color(if lead {
                SeancePalette::violet()
            } else {
                SeancePalette::text()
            })
            .when(lead, |d| carve::bg(d, fill))
            .cursor_pointer()
            .on_click(move |_, window, cx| on(click.clone(), window, cx))
            .child(o.clone())
        }))
}

fn item_row(it: &WeekItem, open: bool, on: &OnClick) -> gpui::Div {
    let sub = [
        it.when.as_deref().unwrap_or(""),
        it.project.as_deref().unwrap_or(""),
        it.text.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let dot = match it.state.as_deref() {
        Some("now") => "busy",
        Some("rsvp") => "bad",
        _ => "",
    };
    div()
        .py_1p5()
        .px_1()
        .flex()
        .items_start()
        .gap_3()
        .child(div().pt(px(6.)).child(pr_dot(dot)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .id(SharedString::from(format!("wk-title-{}", it.key)))
                        .text_sm()
                        .text_color(SeancePalette::text())
                        .when_some(
                            it.links
                                .first()
                                .map(|l| l.url.clone())
                                .filter(|u| seance_core::openroute::is_web_link(u)),
                            |d, url| {
                                d.cursor_pointer()
                                    .hover(|s| s.underline())
                                    .on_click(move |_, _, _| crate::sysopen::open_detached(&url))
                            },
                        )
                        .child(it.title.clone()),
                )
                .when(!sub.is_empty(), |d| {
                    d.child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(SeancePalette::text_faint())
                            .child(sub),
                    )
                })
                .when(!it.options.is_empty(), |d| d.child(options(it, on))),
        )
        .child(div().pt(px(1.)).child(controls(it, open, on)))
}

/// A person (people) or a PR group heading inside a section.
fn sub_label(name: &str, role: &str) -> gpui::Div {
    div()
        .pt_1()
        .pl(px(24.))
        .flex()
        .gap_2()
        .text_xs()
        .child(
            div()
                .text_color(SeancePalette::text())
                .font_weight(FontWeight::SEMIBOLD)
                .child(name.to_string()),
        )
        .child(
            div()
                .text_color(SeancePalette::text_faint())
                .child(role.to_string()),
        )
}

/// The week list in the thread's place. `menu` is the item whose Handle it
/// is open (its button shows pressed).
pub(super) fn render_week(w: &Week, menu: Option<&str>, on: &OnClick) -> AnyElement {
    let (title, right) = if w.ok {
        let of = w.week_of.split(',').next().unwrap_or("");
        (format!("This week · {of}"), format!("{} open", w.open))
    } else {
        ("This week".to_string(), String::new())
    };
    let mut col = div()
        .id("chat-week")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .p_4()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .items_end()
                .gap_3()
                .child(
                    div()
                        .text_lg()
                        .text_color(SeancePalette::text())
                        .child(title),
                )
                .when(!w.updated.is_empty(), |d| {
                    d.child(
                        div()
                            .pb(px(3.))
                            .text_xs()
                            .text_color(SeancePalette::text_faint())
                            .child(format!("updated {}", short_updated(&w.updated))),
                    )
                })
                .child(div().flex_1())
                .child(
                    div()
                        .pb(px(3.))
                        .text_xs()
                        .text_color(SeancePalette::text_dim())
                        .child(right),
                ),
        );
    if !w.ok {
        return col
            .child(
                div()
                    .pt_3()
                    .text_sm()
                    .text_color(SeancePalette::text_faint())
                    .child("week unavailable"),
            )
            .into_any_element();
    }
    for s in &w.sections {
        let n = s.items.len();
        let count = if s.id == "people" {
            format!("{n} {}", if n == 1 { "ask" } else { "asks" })
        } else {
            n.to_string()
        };
        col = col.child(
            div()
                .mt_3()
                .py_1()
                .flex()
                .justify_between()
                .border_t_1()
                .border_color(SeancePalette::border())
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(SeancePalette::text_dim())
                .child(s.title.to_uppercase())
                .child(
                    div()
                        .text_color(SeancePalette::text_faint())
                        .font_weight(FontWeight::NORMAL)
                        .child(count),
                ),
        );
        let mut heading: Option<&str> = None;
        for it in &s.items {
            let (name, role) = match (&it.who, &it.group) {
                (Some(who), _) => (who.as_str(), it.role.as_deref().unwrap_or("")),
                (None, Some(g)) => (g.as_str(), ""),
                _ => ("", ""),
            };
            if !name.is_empty() && heading != Some(name) {
                col = col.child(sub_label(name, role));
            }
            heading = Some(name);
            col = col.child(item_row(it, menu == Some(it.key.as_str()), on));
        }
    }
    col.into_any_element()
}

/// The "Hand it to" menu, in the + menu's card, under the click and over a
/// backdrop that closes it.
pub(super) fn render_hand_menu(
    key: &str,
    at: Point<Pixels>,
    targets: &[HandTarget],
    on: &OnClick,
) -> AnyElement {
    let row = |t: &HandTarget| {
        let (on, click) = (
            on.clone(),
            Click::HandTo {
                key: key.to_string(),
                ws: t.ws.clone(),
                name: t.name.clone(),
            },
        );
        div()
            .id(SharedString::from(format!("wk-to-{}", t.ws)))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .cursor_pointer()
            .when(t.suggested, |d| d.bg(SeancePalette::surface()))
            .hover(|s| s.bg(SeancePalette::surface()))
            .on_click(move |_, window, cx| on(click.clone(), window, cx))
            .child(
                div()
                    .flex_none()
                    .size(px(8.))
                    .rounded_full()
                    .bg(sprite::body_color(&sprite::for_circle(&t.ws))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(if t.suggested {
                        SeancePalette::flame()
                    } else {
                        SeancePalette::text()
                    })
                    .child(t.name.clone()),
            )
            .when(t.suggested, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(SeancePalette::text_faint())
                        .child("suggested"),
                )
            })
    };
    let new = {
        let (on, click) = (
            on.clone(),
            Click::NewCircle {
                key: key.to_string(),
            },
        );
        div()
            .id("wk-to-new")
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .text_color(SeancePalette::text_dim())
            .cursor_pointer()
            .hover(|s| s.bg(SeancePalette::surface()))
            .on_click(move |_, window, cx| on(click.clone(), window, cx))
            .child(div().w(px(8.)).flex().justify_center().child("+"))
            .child("New circle for it")
    };
    let card = div()
        .id("wk-hand-menu")
        .w(px(270.))
        .flex()
        .flex_col()
        .p_1()
        .rounded_lg()
        .border_1()
        .border_color(SeancePalette::border())
        .bg(SeancePalette::bg_elevated())
        .shadow_lg()
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .px_2()
                .py_1()
                .text_xs()
                .text_color(SeancePalette::text_faint())
                .child("Hand it to"),
        )
        .children(targets.iter().map(row))
        .child(new)
        .child(div().mx_2().my_1().h(px(1.)).bg(SeancePalette::border()))
        .child(
            div()
                .px_2()
                .pb_1()
                .text_xs()
                .text_color(SeancePalette::text_faint())
                .child("Sends the item, its note and links. Done when that circle finishes."),
        );
    let close = on.clone();
    deferred(
        div()
            .id("wk-hand-backdrop")
            .absolute()
            .inset_0()
            .occlude()
            .on_click(move |_, window, cx| close(Click::CloseMenu, window, cx))
            .child(
                anchored()
                    .position(point(at.x + px(12.), at.y + px(14.)))
                    .anchor(Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            ),
    )
    .with_priority(10)
    .into_any_element()
}

impl SeanceApp {
    fn week_on(cx: &Context<Self>) -> OnClick {
        let weak = cx.weak_entity();
        Rc::new(move |click, window, cx| {
            let _ = weak.update(cx, |app, cx| app.week_click(click, window, cx));
        })
    }

    pub(super) fn chat_week_row(&self, w: &Week, cx: &Context<Self>) -> AnyElement {
        week_row(w, self.chat.week_open)
            .on_click(cx.listener(|this, _, _, cx| {
                this.chat.week_open = true;
                this.chat.prs_open = false;
                this.chat.week_menu = None;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn render_chat_week(&self, w: &Week, cx: &Context<Self>) -> AnyElement {
        let on = Self::week_on(cx);
        let menu = self.chat.week_menu.as_ref().and_then(|(key, at)| {
            let it = find_item(w, key)?;
            let targets = hand_targets(it.circle.as_deref(), &self.chat.circles);
            Some(render_hand_menu(key, *at, &targets, &on))
        });
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .child(render_week(
                w,
                self.chat.week_menu.as_ref().map(|(k, _)| k.as_str()),
                &on,
            ))
            .children(menu)
            .into_any_element()
    }

    /// The week list, when a round is due one: on its own, so a slow hub
    /// never holds up the open thread.
    pub(super) fn chat_week_fetch(&mut self, cx: &mut Context<Self>) {
        let due = self
            .chat
            .week_at
            .is_none_or(|t| t.elapsed() >= super::WEEK_EVERY);
        if !due || crate::chat_local::is_local() {
            return;
        }
        let started = Instant::now();
        self.chat.week_at = Some(started);
        cx.spawn(async move |this, cx| {
            let got = cx
                .background_executor()
                .spawn(async { chat_api::week() })
                .await;
            let (Ok(w), Some(this)) = (got, this.upgrade()) else {
                return;
            };
            this.update(cx, |app: &mut SeanceApp, cx| {
                app.week_take(w, started);
                cx.notify();
            });
        })
        .detach();
    }

    fn week_take(&mut self, mut w: Week, fetched: Instant) {
        settle(&mut self.chat.week_pending, &mut w, fetched);
        self.chat.week_open &= shows(Some(&w));
        self.chat.week = Some(w);
    }

    fn week_click(&mut self, click: Click, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.week_menu = None;
        let item = |app: &Self, key: &str| {
            app.chat
                .week
                .as_ref()
                .and_then(|w| find_item(w, key))
                .cloned()
        };
        match click {
            Click::CloseMenu => {}
            Click::Menu { key, at } => self.chat.week_menu = Some((key, at)),
            Click::Act { key, act, option } => {
                let ws = if act == "decide" {
                    item(self, &key).and_then(|it| it.circle)
                } else {
                    None
                };
                if let Some(w) = self.chat.week.as_mut() {
                    remove_item(w, &key);
                }
                self.chat.week_pending.insert(key.clone(), Instant::now());
                self.week_send(key, act, ws, option, None, window, cx);
            }
            Click::HandTo { key, ws, name } => {
                let said = format!("Sent to {name}");
                self.week_send(key, "handle", Some(ws), None, Some(said), window, cx);
            }
            Click::NewCircle { key } => {
                if let Some(it) = item(self, &key) {
                    self.open_new_circle_for(&it.title, it.brief(), window, cx);
                }
            }
        }
        cx.notify();
    }

    /// One `week_act` off the UI thread, then the list again either way: a
    /// refused act brings its row back.
    #[allow(clippy::too_many_arguments)]
    fn week_send(
        &mut self,
        key: String,
        act: &'static str,
        ws: Option<String>,
        option: Option<String>,
        said: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let win = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (done, fetched, fresh) = cx
                .background_executor()
                .spawn({
                    let key = key.clone();
                    async move {
                        let done = chat_api::week_act(&key, act, ws.as_deref(), option.as_deref());
                        (done, Instant::now(), chat_api::week().ok())
                    }
                })
                .await;
            let Some(this) = this.upgrade() else { return };
            this.update(cx, |app: &mut SeanceApp, cx| {
                if done.is_err() {
                    app.chat.week_pending.remove(&key);
                }
                if let Some(w) = fresh {
                    app.week_take(w, fetched);
                }
                match (done, said) {
                    (Ok(()), Some(said)) => toast(win, cx, said),
                    (Ok(()), None) => {}
                    (Err(e), _) => {
                        let _ = win.update(cx, |_, window, cx| {
                            window.push_notification(
                                gpui_component::notification::Notification::error(e.to_string()),
                                cx,
                            )
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circle(ws: &str, name: &str) -> CircleRow {
        CircleRow {
            ws: ws.into(),
            name: name.into(),
            ..Default::default()
        }
    }

    fn wss(t: &[HandTarget]) -> Vec<(&str, bool)> {
        t.iter().map(|t| (t.ws.as_str(), t.suggested)).collect()
    }

    #[test]
    fn hand_it_to_lists_the_suggested_circle_first_and_each_circle_once() {
        let circles = [
            circle("main", "Front Desk"),
            circle("org-follows", "Org Follows"),
            circle("product-management", "Product Management"),
        ];
        let t = hand_targets(Some("org-follows"), &circles);
        assert_eq!(
            wss(&t),
            [
                ("org-follows", true),
                ("main", false),
                ("product-management", false)
            ]
        );
        assert_eq!(t[0].name, "Org Follows");
        let t = hand_targets(Some("main"), &circles);
        assert_eq!(wss(&t), [("main", true), ("product-management", false)]);
        let t = hand_targets(Some("product-management"), &circles);
        assert_eq!(wss(&t), [("product-management", true), ("main", false)]);
        assert!(hand_targets(None, &[]).is_empty());
        let t = hand_targets(Some("gone"), &circles[..1]);
        assert_eq!(wss(&t), [("main", false)], "no circle, no row");
    }

    #[test]
    fn hand_it_to_finds_the_other_hubs_circle_by_its_marked_slug() {
        let circles = [circle("m~org-follows", "Org Follows"), circle("m~main", "")];
        let t = hand_targets(Some("org-follows"), &circles);
        assert_eq!(wss(&t), [("m~org-follows", true), ("m~main", false)]);
        assert_eq!(t[1].name, "Front Desk");
    }

    #[test]
    fn an_acted_key_stays_out_of_stale_lists_until_a_later_one_drops_it() {
        let week = |keys: &[&str]| Week {
            ok: true,
            open: keys.len() as u32,
            sections: vec![chat_api::WeekSection {
                id: "top".into(),
                items: keys
                    .iter()
                    .map(|k| WeekItem {
                        key: k.to_string(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let before = Instant::now();
        let sent = before + std::time::Duration::from_millis(5);
        let after = sent + std::time::Duration::from_millis(5);
        let mut pending = HashMap::from([("top:a".to_string(), sent)]);
        // A round fetched before the act still has the row: kept out.
        let mut w = week(&["top:a", "top:b"]);
        settle(&mut pending, &mut w, before);
        assert!(find_item(&w, "top:a").is_none());
        assert_eq!(w.open, 1);
        assert!(pending.contains_key("top:a"));
        // A list from before the act that lacks it does not end the wait.
        settle(&mut pending, &mut week(&["top:b"]), before);
        assert!(pending.contains_key("top:a"));
        // One fetched after the act that lacks it does.
        settle(&mut pending, &mut week(&["top:b"]), after);
        assert!(pending.is_empty());
        // With the wait over (a refused act clears it too), the row is back.
        let mut w = week(&["top:a"]);
        settle(&mut pending, &mut w, after);
        assert!(find_item(&w, "top:a").is_some());
    }

    #[test]
    fn an_acted_row_leaves_at_once_and_an_empty_section_goes_with_it() {
        let it = |key: &str, state: Option<&str>| WeekItem {
            key: key.into(),
            state: state.map(str::to_string),
            ..Default::default()
        };
        let mut w = Week {
            ok: true,
            open: 3,
            today: 1,
            sections: vec![
                chat_api::WeekSection {
                    id: "top".into(),
                    items: vec![it("a", Some("now")), it("b", None)],
                    ..Default::default()
                },
                chat_api::WeekSection {
                    id: "quick".into(),
                    items: vec![it("c", None)],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        remove_item(&mut w, "a");
        assert_eq!((w.open, w.today), (2, 0));
        assert_eq!(w.sections[0].items.len(), 1);
        remove_item(&mut w, "c");
        assert_eq!(w.sections.len(), 1);
        assert!(shows(Some(&w)));
        remove_item(&mut w, "b");
        assert!(!shows(Some(&w)));
        assert!(shows(Some(&Week::default())), "not ok says unavailable");
        remove_item(&mut w, "gone");
        assert_eq!(w.open, 0);
    }
}

/// Stills of the real list, row and menu, fed from a contract-shaped file:
/// `WK_JSON=week.json WK_DIR=out cargo test week_stills -- --ignored`
#[cfg(all(test, target_os = "macos"))]
mod stills {
    use super::*;
    use gpui::{size, Render};
    use std::sync::Arc;

    struct Shot(Week, bool);

    /// Where the pointer rests for the hover still, as env `WK_HOVER=x,y`.
    fn hover_at() -> Option<Point<Pixels>> {
        let v = std::env::var("WK_HOVER").ok()?;
        let (x, y) = v.split_once(',')?;
        Some(point(px(x.parse().ok()?), px(y.parse().ok()?)))
    }

    impl Render for Shot {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            crate::theme::set_active_for_test("abyssal");
            let on: OnClick = Rc::new(|_, _, _| {});
            let first = self.0.sections[0].items[0].clone();
            let circles = [
                CircleRow {
                    ws: "org-follows".into(),
                    name: "Org Follows".into(),
                    ..Default::default()
                },
                CircleRow {
                    ws: "main".into(),
                    name: "Front Desk".into(),
                    ..Default::default()
                },
                CircleRow {
                    ws: "product-management".into(),
                    name: "Product Management".into(),
                    ..Default::default()
                },
            ];
            let targets = hand_targets(first.circle.as_deref(), &circles);
            div()
                .size_full()
                .flex()
                .font_family(".SystemUIFont")
                .bg(SeancePalette::bg())
                .child(
                    div()
                        .w(px(super::super::LIST_W))
                        .h_full()
                        .border_r_1()
                        .border_color(SeancePalette::border())
                        .child(week_row(&self.0, true)),
                )
                .child(render_week(
                    &self.0,
                    self.1.then_some(first.key.as_str()),
                    &on,
                ))
                .when(self.1, |d| {
                    d.child(render_hand_menu(
                        &first.key,
                        point(px(1250.), px(106.)),
                        &targets,
                        &on,
                    ))
                })
        }
    }

    #[test]
    #[ignore = "headless stills; needs WK_JSON and WK_DIR"]
    fn week_stills() {
        let week: Week =
            serde_json::from_slice(&std::fs::read(std::env::var("WK_JSON").unwrap()).unwrap())
                .unwrap();
        let dir = std::path::PathBuf::from(std::env::var("WK_DIR").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        let mut rest = week.clone();
        rest.sections
            .retain(|s| ["decisions", "prs", "meetings"].contains(&s.id.as_str()));
        for (w, menu, name) in [
            (&week, false, "mac-week-list"),
            (&week, true, "mac-week-handle"),
            (&rest, false, "mac-week-decisions"),
        ] {
            let platform = gpui_platform::current_platform(true);
            let mut cx = gpui::HeadlessAppContext::with_platform(
                platform.text_system(),
                Arc::new(()),
                gpui_platform::current_headless_renderer,
            );
            let w = w.clone();
            let win = cx
                .open_window(size(px(1280.), px(800.)), move |_, cx| {
                    cx.new(|_| Shot(w, menu))
                })
                .unwrap();
            cx.run_until_parked();
            cx.update_window(win.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
                if let Some(position) = hover_at() {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Default::default(),
                        }),
                        cx,
                    );
                    window.refresh();
                    window.draw(cx).clear();
                }
            })
            .unwrap();
            let img = cx.capture_screenshot(win.into()).unwrap();
            img.save(dir.join(format!("{name}.png"))).unwrap();
        }
    }
}
