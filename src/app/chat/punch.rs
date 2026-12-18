//! The punch list in Chat: a slim rail on the thread's right edge with two
//! counts (to-dos, questions waiting), and the panel it opens over the thread.
//! Both are drawn from the data alone (no app state), so they render
//! headless too; every button is a [`PunchClick`] handed to the app.

use std::rc::Rc;

use gpui::{div, prelude::*, px, relative, App, FontWeight, SharedString, Window};

use crate::chat_api::Punch;
use crate::theme::SeancePalette;

#[derive(Clone, Debug)]
pub(super) enum PunchClick {
    /// Open or close the panel.
    Toggle,
    /// A question's answer button: (message id, answer).
    Pick(i64, String),
    /// A checkbox.
    Tick(i64),
    /// "Work on" an item: its text.
    Work(String),
}

pub(super) type OnPunch = Rc<dyn Fn(PunchClick, &mut Window, &mut App)>;

/// The rail shows when there is anything to put on it.
pub(super) fn shows(p: Option<&Punch>) -> bool {
    p.is_some_and(|p| !p.todos.is_empty() || !p.questions.is_empty())
}

/// One count row of the rail button: glyph, then the count (accent when above 0, dim at 0).
fn count_row(glyph: &'static str, n: usize) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .text_size(px(11.))
        .line_height(px(14.))
        .text_color(if n > 0 {
            SeancePalette::flame()
        } else {
            SeancePalette::text_dim()
        })
        .child(glyph)
        .child(div().font_weight(FontWeight::BOLD).child(n.to_string()))
}

/// The slim rail: one button holding both counts (to-dos still open, questions still waiting).
pub(super) fn punch_rail(p: &Punch, open: bool, on: &OnPunch) -> gpui::Div {
    let todos = p.todos.iter().filter(|i| !i.done).count();
    let on = on.clone();
    let btn = div()
        .id("punch-rail")
        .flex_none()
        .w(px(36.))
        .py_1()
        .flex()
        .flex_col()
        .items_center()
        .gap_0p5()
        .rounded_lg()
        .border_1()
        .border_color(if open {
            SeancePalette::flame()
        } else {
            SeancePalette::border()
        })
        .bg(SeancePalette::surface())
        .cursor_pointer()
        .hover(|s| s.border_color(SeancePalette::flame()))
        .on_click(move |_, window, cx| on(PunchClick::Toggle, window, cx))
        .child(count_row("☑", todos))
        .child(count_row("?", p.open_questions as usize));
    div()
        .flex_none()
        .w(px(44.))
        .h_full()
        .pt_2()
        .flex()
        .flex_col()
        .items_center()
        .bg(SeancePalette::bg())
        .border_l_1()
        .border_color(SeancePalette::border())
        .child(btn)
}

fn label(text: &'static str) -> gpui::Div {
    div()
        .px_1()
        .pt_3()
        .pb_1()
        .text_size(px(10.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(SeancePalette::text_dim())
        .child(text)
}

fn pill(
    id: String,
    text: String,
    first: bool,
    on: &OnPunch,
    click: PunchClick,
) -> gpui::Stateful<gpui::Div> {
    let on = on.clone();
    div()
        .id(SharedString::from(id))
        .flex_none()
        .self_start()
        .px_2p5()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(if first {
            SeancePalette::flame()
        } else {
            SeancePalette::border()
        })
        .text_xs()
        .text_color(if first {
            SeancePalette::flame()
        } else {
            SeancePalette::text_dim()
        })
        .cursor_pointer()
        .hover(|s| s.text_color(SeancePalette::text()))
        .on_click(move |_, window, cx| on(click.clone(), window, cx))
        .child(text)
}

/// The panel: header and progress, questions waiting on you, then the items.
pub(super) fn punch_panel(p: &Punch, on: &OnPunch) -> gpui::Stateful<gpui::Div> {
    let total = p.todos.len();
    let done = p.todos.iter().filter(|i| i.done).count();
    let frac = if total == 0 {
        0.
    } else {
        done as f32 / total as f32
    };
    let mut body = div()
        .id("punch-panel")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .px_3()
        .pb_3()
        .bg(SeancePalette::surface())
        .border_l_1()
        .border_color(SeancePalette::border())
        .child(
            div()
                .flex_none()
                .pt_3()
                .flex()
                .items_baseline()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(SeancePalette::text())
                        .child("Punch list"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(SeancePalette::text_dim())
                        .child(format!(
                            "{done} of {total} done · {} question{}",
                            p.open_questions,
                            if p.open_questions == 1 { "" } else { "s" }
                        )),
                ),
        )
        .child(
            div()
                .flex_none()
                .mt_2()
                .h(px(3.))
                .rounded_full()
                .bg(SeancePalette::border())
                .child(
                    div()
                        .h_full()
                        .w(relative(frac))
                        .rounded_full()
                        .bg(SeancePalette::flame()),
                ),
        );
    if !p.questions.is_empty() {
        body = body.child(label("WAITING ON YOU"));
    }
    for q in &p.questions {
        let card = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .mb_2()
            .p_2p5()
            .rounded_lg()
            .border_1()
            .border_color(SeancePalette::border())
            .text_sm()
            .child(
                div()
                    .text_color(if q.answered {
                        SeancePalette::text_dim()
                    } else {
                        SeancePalette::text()
                    })
                    .child(if q.answered {
                        let pick = if q.picked.is_empty() {
                            "answered"
                        } else {
                            q.picked.as_str()
                        };
                        format!("{} ✓ {pick}", q.text)
                    } else {
                        q.text.clone()
                    }),
            );
        body = body.child(if q.answered {
            card.opacity(0.6)
        } else {
            card.children(q.choices.iter().enumerate().map(|(i, c)| {
                pill(
                    format!("punch-q-{}-{i}", q.id),
                    c.clone(),
                    i == 0,
                    on,
                    PunchClick::Pick(q.id, c.clone()),
                )
            }))
        });
    }
    if total > 0 {
        body = body.child(label("TO DO"));
    }
    for it in &p.todos {
        let tick = on.clone();
        let id = it.id;
        let group: SharedString = format!("punch-row-{id}").into();
        body = body.child(
            div()
                .id(SharedString::from(format!("punch-item-{id}")))
                .group(group.clone())
                .flex_none()
                .flex()
                .items_start()
                .gap_2()
                .px_1()
                .py_1p5()
                .rounded_md()
                .hover(|s| s.bg(SeancePalette::bg()))
                .child(
                    div()
                        .id(SharedString::from(format!("punch-box-{id}")))
                        .flex_none()
                        .mt(px(2.))
                        .size(px(16.))
                        .rounded_sm()
                        .border_1()
                        .border_color(if it.done {
                            SeancePalette::flame()
                        } else {
                            SeancePalette::text_dim()
                        })
                        .when(it.done, |d| d.bg(SeancePalette::flame()))
                        .text_color(SeancePalette::bg())
                        .text_size(px(11.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(move |_, window, cx| tick(PunchClick::Tick(id), window, cx))
                        .child(if it.done { "✓" } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(if it.done {
                            SeancePalette::text_dim()
                        } else {
                            SeancePalette::text()
                        })
                        .when(it.done, |d| d.line_through())
                        .child(it.text.clone()),
                )
                .when(!it.done, |d| {
                    d.child(
                        pill(
                            format!("punch-work-{id}"),
                            "Work on".into(),
                            true,
                            on,
                            PunchClick::Work(it.text.clone()),
                        )
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.)),
                    )
                }),
        );
    }
    body
}

/// An item ticked or unticked, shown at once: its new state (what to tell Invoke), or none for an unknown id.
pub(super) fn tick(p: &mut Punch, id: i64) -> Option<bool> {
    let i = p.todos.iter_mut().find(|i| i.id == id)?;
    i.done = !i.done;
    Some(i.done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_api::{PunchItem, PunchQuestion};

    fn item(id: i64, done: bool) -> PunchItem {
        PunchItem {
            id,
            text: format!("item {id}"),
            done,
        }
    }

    #[test]
    fn ticking_flips_one_item_and_an_unknown_id_changes_nothing() {
        let mut p = Punch {
            todos: vec![item(1, false), item(2, true)],
            ..Default::default()
        };
        assert_eq!(tick(&mut p, 1), Some(true));
        assert_eq!(tick(&mut p, 2), Some(false));
        assert_eq!(
            p.todos.iter().map(|i| i.done).collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(tick(&mut p, 9), None);
        assert_eq!(p.todos.iter().filter(|i| i.done).count(), 1);
    }

    #[test]
    fn the_rail_shows_for_items_or_questions_and_not_for_nothing() {
        assert!(!shows(None));
        assert!(!shows(Some(&Punch::default())));
        assert!(shows(Some(&Punch {
            todos: vec![item(1, false)],
            ..Default::default()
        })));
        let q = PunchQuestion {
            id: 3,
            text: "?".into(),
            ..Default::default()
        };
        assert!(shows(Some(&Punch {
            questions: vec![q],
            open_questions: 1,
            ..Default::default()
        })));
    }

    #[test]
    fn a_thread_answer_without_a_punch_list_reads_as_none() {
        let t: crate::chat_api::Thread = serde_json::from_str(r#"{"messages":[]}"#).unwrap();
        assert!(t.punch.is_none());
        let t: crate::chat_api::Thread = serde_json::from_str(
            r#"{"messages":[],"punch":{"questions":[{"id":4,"text":"Ship it?","choices":["Yes","No"],"picked":"","answered":false}],"todos":[{"id":1,"text":"a","done":true}],"open_questions":1,"done":1}}"#,
        )
        .unwrap();
        let p = t.punch.unwrap();
        assert_eq!(
            (
                p.open_questions,
                p.todos[0].done,
                p.questions[0].choices.len()
            ),
            (1, true, 2)
        );
    }

    /// Stills of the rail closed and the panel open, drawn headless from mock
    /// data: `PUNCH_DIR=out cargo test punch_stills -- --ignored`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "headless stills; needs PUNCH_DIR"]
    fn punch_stills() {
        use gpui::{AppContext as _, Context, IntoElement, Window};
        use std::sync::Arc;

        struct Shot(bool);
        impl gpui::Render for Shot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::theme::set_active_for_test("abyssal");
                let it = |id, text: &str, done| PunchItem {
                    id,
                    text: text.into(),
                    done,
                };
                let p = Punch {
                    questions: vec![
                        PunchQuestion {
                            id: 1,
                            text: "Send items 1 to 3 as one frame-by-frame batch?".into(),
                            choices: vec!["Send items 1 to 3".into(), "I'll pick myself".into()],
                            ..Default::default()
                        },
                        PunchQuestion {
                            id: 2,
                            text: "Ship the AFK move tonight?".into(),
                            choices: vec!["Ship".into(), "Wait".into()],
                            picked: "Ship".into(),
                            answered: true,
                        },
                    ],
                    todos: vec![
                        it(1, "Top nav input shape and focus vs Figma", true),
                        it(
                            2,
                            "Pick which of the 48 differing Figma frames to fix",
                            true,
                        ),
                        it(
                            3,
                            "/users: Follow on org rows, facepile, Suggested For You",
                            false,
                        ),
                        it(
                            4,
                            "Explore: Escape clears text, error state keyword row",
                            false,
                        ),
                        it(5, "Michael's iOS and Android tickets (2119)", false),
                    ],
                    open_questions: 1,
                };
                let on: OnPunch = Rc::new(|_, _, _| {});
                let thread = div().flex_1().h_full().p_4().text_sm().text_color(SeancePalette::text())
                    .child("Here is what is still unsettled, matched against my log. Still open or unconfirmed: ...");
                div()
                    .size_full()
                    .relative()
                    .flex()
                    .font_family(".SystemUIFont")
                    .bg(SeancePalette::bg())
                    .child(thread)
                    .child(punch_rail(&p, self.0, &on))
                    .when(self.0, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right(px(44.))
                                .w(px(320.))
                                .child(punch_panel(&p, &on)),
                        )
                    })
            }
        }
        let dir = std::path::PathBuf::from(std::env::var("PUNCH_DIR").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        for (open, name) in [(false, "mac-rail-closed"), (true, "mac-panel-open")] {
            let platform = gpui_platform::current_platform(true);
            let mut cx = gpui::HeadlessAppContext::with_platform(
                platform.text_system(),
                Arc::new(()),
                gpui_platform::current_headless_renderer,
            );
            let win = cx
                .open_window(gpui::size(px(900.), px(560.)), move |_, cx| {
                    cx.new(|_| Shot(open))
                })
                .unwrap();
            cx.run_until_parked();
            cx.update_window(win.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
            .unwrap();
            cx.capture_screenshot(win.into())
                .unwrap()
                .save(dir.join(format!("{name}.png")))
                .unwrap();
        }
    }

    /// The rail alone with three count pairs: `PUNCH_DIR=out cargo test punch_badge_stills -- --ignored`
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "headless stills; needs PUNCH_DIR"]
    fn punch_badge_stills() {
        use gpui::{AppContext as _, Context, IntoElement, Window};
        use std::sync::Arc;

        struct Shot(usize, u32);
        impl gpui::Render for Shot {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                crate::theme::set_active_for_test("abyssal");
                let todos = (0..self.0)
                    .map(|i| PunchItem {
                        id: i as i64,
                        text: "x".into(),
                        done: false,
                    })
                    .collect();
                let p = Punch {
                    todos,
                    open_questions: self.1,
                    ..Default::default()
                };
                let on: OnPunch = Rc::new(|_, _, _| {});
                div()
                    .w(px(44.))
                    .h(px(90.))
                    .font_family(".SystemUIFont")
                    .child(punch_rail(&p, false, &on))
            }
        }
        let dir = std::path::PathBuf::from(std::env::var("PUNCH_DIR").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        for (n, q) in [(3, 1), (12, 0), (0, 0)] {
            let platform = gpui_platform::current_platform(true);
            let mut cx = gpui::HeadlessAppContext::with_platform(
                platform.text_system(),
                Arc::new(()),
                gpui_platform::current_headless_renderer,
            );
            let win = cx
                .open_window(gpui::size(px(44.), px(90.)), move |_, cx| {
                    cx.new(|_| Shot(n, q))
                })
                .unwrap();
            cx.run_until_parked();
            cx.update_window(win.into(), |_, window, cx| {
                window.refresh();
                window.draw(cx).clear();
            })
            .unwrap();
            cx.capture_screenshot(win.into())
                .unwrap()
                .save(dir.join(format!("rail-{n}-{q}.png")))
                .unwrap();
        }
    }
}
