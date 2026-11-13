//! Per-pane prompt dropdown: the `≡` chip in a terminal pane's header lists
//! the user's prompts (`prompts.json`, daemon-side), sends one into THAT pane,
//! and manages the list (add / edit / delete). A body containing `{}` opens a
//! fill-in dialog first; without it the prompt is sent as-is.
//!
//! Builtins stay palette-only (ctrl+shift+k); this list is the user's file.

use gpui::{div, prelude::*, px, Context, Entity, Focusable as _, SharedString, Window};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::StyledExt as _;

use crate::prompts::{self, PromptEntry};
use crate::theme::SeancePalette;

use super::menus::load_chip_bounds;
use super::util::tip;
use super::SeanceApp;

pub(super) struct PromptMenuOpen {
    pub slug: String,
    /// First click on a row's `×` arms it; the second deletes.
    pub delete_armed: Option<String>,
    pub error: Option<String>,
}

pub(super) enum PromptDialog {
    Fill {
        slug: String,
        title: String,
        body: String,
        value: Entity<InputState>,
    },
    Edit {
        /// `None` = new prompt.
        id: Option<String>,
        title: Entity<InputState>,
        body: Entity<InputState>,
        error: Option<String>,
    },
}

pub(super) fn chip_key(slug: &str) -> String {
    format!("prompt-chip-{slug}")
}

impl SeanceApp {
    fn user_prompts_json(&self) -> Option<String> {
        self.remote_cache.get(&prompts::remote_config_path())
    }

    fn user_prompts(&self) -> Result<Vec<PromptEntry>, String> {
        prompts::user_entries(self.user_prompts_json().as_deref())
    }

    pub(super) fn toggle_prompt_menu(&mut self, slug: &str, cx: &mut Context<Self>) {
        if self.prompt_menu.as_ref().is_some_and(|m| m.slug == slug) {
            self.prompt_menu = None;
        } else {
            self.prompt_menu = Some(PromptMenuOpen {
                slug: slug.to_string(),
                delete_armed: None,
                error: None,
            });
        }
        cx.notify();
    }

    pub(super) fn close_prompt_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.prompt_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn close_prompt_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(d) = self.prompt_dialog.take() else {
            return false;
        };
        let slug = match d {
            PromptDialog::Fill { slug, .. } => Some(slug),
            PromptDialog::Edit { .. } => self.active_slug.clone(),
        };
        if let Some(slug) = slug {
            self.focus_pane_if_possible(&slug, cx);
            self.pending_focus = Some(slug);
        }
        let _ = window;
        cx.notify();
        true
    }

    fn prompt_pick(
        &mut self,
        slug: &str,
        p: &PromptEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_menu = None;
        if !prompts::has_var(&p.body) {
            self.send_prompt(slug, &p.body, "", cx);
            return;
        }
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder("value for {} — paste, add more if you like")
        });
        cx.subscribe_in(
            &value,
            window,
            |this: &mut SeanceApp, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.commit_prompt_fill(window, cx);
                }
            },
        )
        .detach();
        let focus = value.read(cx).focus_handle(cx);
        self.prompt_dialog = Some(PromptDialog::Fill {
            slug: slug.to_string(),
            title: p.title.clone(),
            body: p.body.clone(),
            value,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_prompt_fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(PromptDialog::Fill {
            slug, body, value, ..
        }) = self.prompt_dialog.as_ref()
        else {
            return;
        };
        let v = value.read(cx).value().to_string();
        if v.trim().is_empty() {
            return;
        }
        let (slug, body) = (slug.clone(), body.clone());
        self.prompt_dialog = None;
        self.send_prompt(&slug, &body, &v, cx);
        let _ = window;
    }

    fn send_prompt(&mut self, slug: &str, body: &str, value: &str, cx: &mut Context<Self>) {
        let cwd = self
            .panes
            .iter()
            .find(|p| p.slug == slug)
            .map(|p| p.cwd.clone())
            .unwrap_or_else(|| ".".into());
        let text = prompts::fill(body, slug, &cwd, value);
        let _ = self.client.inject(slug, &text, true);
        self.focus_pane_if_possible(slug, cx);
        self.pending_focus = Some(slug.to_string());
        cx.notify();
    }

    fn open_prompt_editor(
        &mut self,
        edit: Option<&PromptEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt_menu = None;
        let (t0, b0) = edit
            .map(|p| (p.title.clone(), p.body.clone()))
            .unwrap_or_default();
        let title = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("cadence slack thread")
                .default_value(t0)
        });
        let body = cx.new(|cx| {
            InputState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("connect to this cadence slack thread {}")
                .default_value(b0)
        });
        cx.subscribe_in(
            &title,
            window,
            |this: &mut SeanceApp, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.commit_prompt_editor(window, cx);
                }
            },
        )
        .detach();
        // Body: Enter is a newline; ctrl+Enter saves.
        cx.subscribe_in(
            &body,
            window,
            |this: &mut SeanceApp, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter {
                    secondary: true, ..
                } = ev
                {
                    this.commit_prompt_editor(window, cx);
                }
            },
        )
        .detach();
        let focus = title.read(cx).focus_handle(cx);
        self.prompt_dialog = Some(PromptDialog::Edit {
            id: edit.map(|p| p.id.clone()),
            title,
            body,
            error: None,
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    fn commit_prompt_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(PromptDialog::Edit {
            id, title, body, ..
        }) = self.prompt_dialog.as_ref()
        else {
            return;
        };
        let t = title.read(cx).value().trim().to_string();
        let b = body.read(cx).value().trim_end().to_string();
        let id = id.clone();
        let result = if t.is_empty() || b.trim().is_empty() {
            Err("title and prompt are both required".to_string())
        } else {
            prompts::upsert_user(self.user_prompts_json().as_deref(), id.as_deref(), &t, &b)
                .map(|(json, _)| json)
        };
        match result {
            Ok(json) => {
                self.save_user_prompts(json, cx);
                self.close_prompt_dialog(window, cx);
            }
            Err(e) => {
                if let Some(PromptDialog::Edit { error, .. }) = self.prompt_dialog.as_mut() {
                    *error = Some(e);
                }
                cx.notify();
            }
        }
    }

    fn delete_prompt(&mut self, id: &str, cx: &mut Context<Self>) {
        match prompts::remove_user(self.user_prompts_json().as_deref(), id) {
            Ok(json) => {
                self.save_user_prompts(json, cx);
                if let Some(m) = self.prompt_menu.as_mut() {
                    m.delete_armed = None;
                }
            }
            Err(e) => {
                if let Some(m) = self.prompt_menu.as_mut() {
                    m.error = Some(e);
                }
            }
        }
        cx.notify();
    }

    /// Optimistic: the cache shows the new list now; the bridge write (atomic
    /// daemon-side) runs off the UI thread.
    fn save_user_prompts(&mut self, json: String, cx: &mut Context<Self>) {
        let path = prompts::remote_config_path();
        self.remote_cache.put(&path, Some(json.clone()));
        let client = std::sync::Arc::clone(&self.client);
        cx.background_executor()
            .spawn(async move {
                if let Err(e) = client.fs_write(&path, json.as_bytes()) {
                    eprintln!("[seance gui] prompts.json write error: {e}");
                }
            })
            .detach();
    }

    /// Click-away scrim + panel hanging below the pane's `≡` chip. Mounted at
    /// the app root (see `render_host_menu_scrim` for why not under the chip).
    pub(super) fn render_prompt_menu(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let open = self.prompt_menu.as_ref()?;
        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        const W: f32 = 340.;
        let (left, top) = match load_chip_bounds(&chip_key(&open.slug)) {
            Some(b) => {
                let right = f32::from(b.origin.x) + f32::from(b.size.width);
                (
                    (right - W).clamp(8., (vw - W - 8.).max(8.)),
                    f32::from(b.origin.y) + f32::from(b.size.height) + 4.,
                )
            }
            None => (((vw - W) / 2.).max(8.), 60.),
        };
        let max_h = (vh - top - 8.).max(120.);
        let slug = open.slug.clone();
        let (entries, load_err) = match self.user_prompts() {
            Ok(v) => (v, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        let rows: Vec<gpui::AnyElement> = entries
            .iter()
            .map(|p| {
                self.render_prompt_row(
                    &slug,
                    p,
                    open.delete_armed.as_deref() == Some(p.id.as_str()),
                    cx,
                )
            })
            .collect();
        let empty = rows.is_empty() && load_err.is_none();
        let error = load_err.or_else(|| open.error.clone());
        Some(
            div()
                .id("prompt-menu-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_prompt_menu(cx);
                    }),
                )
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_prompt_menu(cx);
                    }),
                )
                .child(
                    div()
                        .id("prompt-menu")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(W))
                        .max_h(px(max_h))
                        .flex()
                        .flex_col()
                        .rounded_md()
                        .border_1()
                        .border_color(SeancePalette::flame_dim())
                        .bg(SeancePalette::bg_elevated())
                        .occlude()
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .border_b_1()
                                .border_color(SeancePalette::border())
                                .text_xs()
                                .text_color(SeancePalette::text_faint())
                                .child(format!("send to {slug} · {{}} asks for a value")),
                        )
                        .child(
                            div()
                                .id("prompt-menu-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .flex()
                                .flex_col()
                                .py_1()
                                .children(rows)
                                .when(empty, |d| {
                                    d.child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .text_xs()
                                            .text_color(SeancePalette::text_faint())
                                            .child("no prompts yet"),
                                    )
                                }),
                        )
                        .children(error.map(|e| {
                            div()
                                .px_2()
                                .py_1()
                                .border_t_1()
                                .border_color(SeancePalette::border())
                                .text_xs()
                                .text_color(SeancePalette::danger())
                                .child(e)
                        }))
                        .child(
                            div()
                                .id("prompt-menu-new")
                                .px_2()
                                .py_1()
                                .border_t_1()
                                .border_color(SeancePalette::border())
                                .text_xs()
                                .cursor_pointer()
                                .text_color(SeancePalette::text_faint())
                                .hover(|s| {
                                    s.bg(SeancePalette::surface())
                                        .text_color(SeancePalette::flame())
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_prompt_editor(None, window, cx);
                                }))
                                .child("+ new prompt"),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_prompt_row(
        &self,
        slug: &str,
        p: &PromptEntry,
        armed: bool,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let preview: String = p
            .body
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .chars()
            .take(80)
            .collect();
        let id = p.id.clone();
        let (pick, edit) = (p.clone(), p.clone());
        let pick_slug = slug.to_string();
        let action = |key: &str, label: &'static str| {
            div()
                .id(SharedString::from(format!("prompt-{key}-{id}")))
                .flex_none()
                .px_1()
                .rounded_sm()
                .text_xs()
                .cursor_pointer()
                .text_color(SeancePalette::text_faint())
                .child(label)
        };
        div()
            .id(SharedString::from(format!("prompt-row-{id}")))
            .px_2()
            .py_1()
            .flex()
            .flex_row()
            .items_start()
            .gap_1()
            .cursor_pointer()
            .hover(|s| s.bg(SeancePalette::surface()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.prompt_pick(&pick_slug, &pick, window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_xs()
                            .text_color(SeancePalette::text())
                            .truncate()
                            .child(if prompts::has_var(&p.body) {
                                format!("{} {{}}", p.title)
                            } else {
                                p.title.clone()
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(SeancePalette::text_faint())
                            .truncate()
                            .child(preview),
                    ),
            )
            .child(
                action("edit", "✎")
                    .hover(|s| s.text_color(SeancePalette::flame()))
                    .tooltip(tip("edit"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_prompt_editor(Some(&edit), window, cx);
                    })),
            )
            .child(
                action("del", if armed { "delete?" } else { "×" })
                    .when(armed, |d| {
                        d.bg(SeancePalette::danger())
                            .text_color(SeancePalette::bg())
                    })
                    .hover(|s| s.text_color(SeancePalette::danger()))
                    .tooltip(tip("delete — click twice"))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            if armed {
                                this.delete_prompt(&id, cx);
                            } else if let Some(m) = this.prompt_menu.as_mut() {
                                m.delete_armed = Some(id.clone());
                                cx.notify();
                            }
                        }
                    })),
            )
            .into_any_element()
    }

    /// The fill-in or add/edit modal. Same overlay shape as the quicklaunch editor.
    pub(super) fn render_prompt_dialog(&self, cx: &Context<Self>) -> Option<gpui::AnyElement> {
        let d = self.prompt_dialog.as_ref()?;
        let label = |s: String| {
            div()
                .text_xs()
                .text_color(SeancePalette::text_faint())
                .child(s)
        };
        let (heading, fields, ok_label): (String, Vec<gpui::AnyElement>, &'static str) = match d {
            PromptDialog::Fill {
                slug,
                title,
                body,
                value,
            } => (
                format!("{title} → {slug}"),
                vec![
                    div()
                        .text_xs()
                        .text_color(SeancePalette::text_faint())
                        .child(body.clone())
                        .into_any_element(),
                    Input::new(value).into_any_element(),
                    label("enter sends · shift+enter for a new line".into()).into_any_element(),
                ],
                "send",
            ),
            PromptDialog::Edit {
                id,
                title,
                body,
                error,
            } => (
                if id.is_some() {
                    "edit prompt".into()
                } else {
                    "new prompt".into()
                },
                [
                    Some(label("title".into()).into_any_element()),
                    Some(Input::new(title).into_any_element()),
                    Some(
                        label(
                            "prompt — {} marks the value you'll be asked for when sending".into(),
                        )
                        .into_any_element(),
                    ),
                    Some(Input::new(body).into_any_element()),
                    Some(label("ctrl+enter saves".into()).into_any_element()),
                    error.clone().map(|e| {
                        div()
                            .text_xs()
                            .text_color(SeancePalette::danger())
                            .child(e)
                            .into_any_element()
                    }),
                ]
                .into_iter()
                .flatten()
                .collect(),
                "save",
            ),
        };
        let button = |id: &'static str, primary: bool| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .when(primary, |d| {
                    d.bg(SeancePalette::surface())
                        .text_color(SeancePalette::flame())
                })
                .when(!primary, |d| d.text_color(SeancePalette::text_faint()))
                .hover(|s| s.bg(SeancePalette::border()))
        };
        Some(
            div()
                .id("prompt-dialog-overlay")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.5))
                .occlude()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_prompt_dialog(window, cx);
                }))
                .child(
                    div()
                        .id("prompt-dialog-card")
                        .w(px(520.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(SeancePalette::flame_dim())
                        .bg(SeancePalette::bg_elevated())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(SeancePalette::text())
                                .child(heading),
                        )
                        .children(fields)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("prompt-dialog-cancel", false)
                                        .child("cancel")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_prompt_dialog(window, cx);
                                        })),
                                )
                                .child(button("prompt-dialog-ok", true).child(ok_label).on_click(
                                    cx.listener(|this, _, window, cx| match this.prompt_dialog {
                                        Some(PromptDialog::Fill { .. }) => {
                                            this.commit_prompt_fill(window, cx)
                                        }
                                        Some(PromptDialog::Edit { .. }) => {
                                            this.commit_prompt_editor(window, cx)
                                        }
                                        None => {}
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }
}
