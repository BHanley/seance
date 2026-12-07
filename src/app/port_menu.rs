//! Port preview chip: a pane that is serving a port shows `● :5173 ▾` on
//! its title strip. The menu opens it on this machine, on the pane's machine
//! or on the phone (the daemon routes each, `GuiRequest::OpenPort`), or copies
//! the phone link.

use gpui::{div, prelude::*, px, Context, SharedString, Window};

use seance_core::ports::ListenPort;
use seance_core::protocol::GuiRequest;

use crate::theme::SeancePalette;

use super::menus::{load_chip_bounds, store_chip_bounds};
use super::SeanceApp;

pub(super) fn chip_key(slug: &str, port: u16) -> String {
    format!("port-chip-{slug}-{port}")
}

/// The chip itself; the app adds the click. Split out so a headless render
/// draws the same element.
pub(super) fn chip_el(key: String, port: u16, open: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(key.clone()))
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .whitespace_nowrap()
        .bg(if open {
            SeancePalette::border()
        } else {
            SeancePalette::bg()
        })
        .text_color(SeancePalette::flame())
        .hover(|s| s.bg(SeancePalette::border()))
        .cursor_pointer()
        .child(
            gpui::canvas(
                move |bounds, _, _| store_chip_bounds(&key, bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child("●")
        .child(format!(":{port} ▾"))
}

/// One menu row: `Open on Mac` with its hint on the right. The first row is
/// the default pick and reads lit.
pub(super) fn row_el(on: &str, hint: &'static str, hot: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("port-open-{on}")))
        .flex()
        .justify_between()
        .items_center()
        .px_3()
        .py_1p5()
        .text_sm()
        .when(hot, |d| d.bg(SeancePalette::border()))
        .text_color(if hot {
            SeancePalette::flame()
        } else {
            SeancePalette::text()
        })
        .hover(|s| {
            s.bg(SeancePalette::border())
                .text_color(SeancePalette::flame())
        })
        .cursor_pointer()
        .child(format!("Open on {on}"))
        .child(
            div()
                .text_xs()
                .text_color(SeancePalette::text_faint())
                .child(hint),
        )
}

pub(super) fn copy_el() -> gpui::Stateful<gpui::Div> {
    div()
        .id("port-copy-link")
        .px_3()
        .py_1p5()
        .border_t_1()
        .border_color(SeancePalette::border())
        .text_sm()
        .text_color(SeancePalette::text_faint())
        .hover(|s| s.text_color(SeancePalette::flame()))
        .cursor_pointer()
        .child("Copy link")
}

pub(super) const MENU_W: f32 = 300.;

pub(super) fn card_el(
    header: String,
    rows: Vec<gpui::AnyElement>,
    copy: gpui::AnyElement,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id("port-menu")
        .w(px(MENU_W))
        .flex()
        .flex_col()
        .rounded_md()
        .border_1()
        .border_color(SeancePalette::flame_dim())
        .bg(SeancePalette::bg_elevated())
        .occlude()
        .child(
            div()
                .px_3()
                .py_1p5()
                .border_b_1()
                .border_color(SeancePalette::border())
                .text_xs()
                .text_color(SeancePalette::text_faint())
                .child(header),
        )
        .child(div().py_1().children(rows))
        .child(copy)
}

/// Menu rows for a port: this machine, the pane's machine if another, phone.
pub(super) fn menu_rows(here: &str, machine: &str) -> Vec<(String, &'static str)> {
    let mut rows = vec![(here.to_string(), "this window")];
    if !machine.is_empty() && !machine.eq_ignore_ascii_case(here) {
        rows.push((machine.to_string(), "its browser"));
    }
    rows.push(("phone".into(), "sends a link"));
    rows
}

pub(super) fn render_port_chip(
    slug: &str,
    lp: &ListenPort,
    open: bool,
    cx: &Context<SeanceApp>,
) -> gpui::AnyElement {
    let pick = (slug.to_string(), lp.port);
    chip_el(chip_key(slug, lp.port), lp.port, open)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.port_menu = if this.port_menu.as_ref() == Some(&pick) {
                None
            } else {
                Some(pick.clone())
            };
            cx.notify();
            cx.stop_propagation();
        }))
        .into_any_element()
}

impl SeanceApp {
    pub(super) fn ports_arg(&self, slug: &str) -> (Vec<ListenPort>, Option<u16>) {
        let ports = self.pane_ports.get(slug).cloned().unwrap_or_default();
        let open = self
            .port_menu
            .as_ref()
            .filter(|(s, _)| s == slug)
            .map(|(_, p)| *p);
        (ports, open)
    }

    pub(super) fn close_port_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.port_menu.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(super) fn render_port_menu(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (slug, port) = self.port_menu.clone()?;
        let lp = self
            .pane_ports
            .get(&slug)?
            .iter()
            .find(|p| p.port == port)?
            .clone();
        let vw = f32::from(window.viewport_size().width);
        let (left, top) = match load_chip_bounds(&chip_key(&slug, port)) {
            Some(b) => {
                let right = f32::from(b.origin.x) + f32::from(b.size.width);
                (
                    (right - MENU_W).clamp(8., (vw - MENU_W - 8.).max(8.)),
                    f32::from(b.origin.y) + f32::from(b.size.height) + 4.,
                )
            }
            None => (((vw - MENU_W) / 2.).max(8.), 60.),
        };
        let here = crate::sysopen::this_machine();
        let machine = if lp.machine.is_empty() {
            here.clone()
        } else {
            lp.machine.clone()
        };
        let rows = menu_rows(&here, &machine)
            .into_iter()
            .enumerate()
            .map(|(i, (on, hint))| {
                let slug = slug.clone();
                row_el(&on, hint, i == 0)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.client.send(GuiRequest::OpenPort {
                            pane: slug.clone(),
                            port,
                            on: on.to_lowercase(),
                        });
                        this.close_port_menu(cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let link = lp.link.clone();
        let copy = copy_el()
            .on_click(cx.listener(move |this, _, _, cx| {
                let url = if link.is_empty() {
                    format!("http://localhost:{port}/")
                } else {
                    link.clone()
                };
                let _ = crate::clipboard::copy_text_to_clipboard(&url, cx);
                this.close_port_menu(cx);
            }))
            .into_any_element();
        let header = format!("{} on the {machine} · port {port}", lp.name);
        Some(
            div()
                .id("port-menu-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_port_menu(cx);
                    }),
                )
                .child(
                    card_el(header, rows, copy)
                        .absolute()
                        .left(px(left))
                        .top(px(top)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_panes_own_machine_gets_a_row_only_when_it_is_another() {
        let on = |here, m| {
            super::menu_rows(here, m)
                .into_iter()
                .map(|r| r.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(on("Mac", "XPS"), ["Mac", "XPS", "phone"]);
        assert_eq!(on("Mac", "mac"), ["Mac", "phone"]);
    }
}
