//! Hosts: each space gets a "<Space> Host" circle, and a "Front Desk" sits
//! above them. Only on the standalone Mac build (the owner's setup has its own
//! hosts); the lead of each is started in `~/Seance/<circle>` with a brief.

use super::SeanceApp;
use crate::theme::SeancePalette;
use gpui::{div, prelude::*, px, AnyElement, Context, SharedString};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(super) const FRONT_DESK: &str = "front-desk";

/// A host circle's slug: stable across renames of its space.
pub(super) fn host_slug(space_id: &str) -> String {
    format!("host-{space_id}")
}

pub(super) fn is_host(slug: &str) -> bool {
    slug.starts_with("host-")
}

/// Spaces that have circles but no host (and aren't the Front Desk's space):
/// `(id, name)`.
pub(super) fn spaces_without_host(
    spaces: &[(String, String, Vec<String>)],
) -> Vec<(String, String)> {
    spaces
        .iter()
        .filter(|(_, _, c)| !c.is_empty() && !c.iter().any(|s| is_host(s) || s == FRONT_DESK))
        .map(|(id, name, _)| (id.clone(), name.clone()))
        .collect()
}

pub(super) fn host_brief(space: &str) -> String {
    format!(
        "# {space} Host\n\n\
You are the host of the \"{space}\" space in Seance. You keep the space moving; you never do the work yourself.\n\n\
- Keep `TRACKER.md` in this folder: what is in flight in the space, and what waits on the person you work for. Newest first, short lines.\n\
- Take reports from the space's leads. They send you one line with `seance ctl tell`. Fold each into the tracker.\n\
- Route new asks. When the person brings something new, pick the circle it belongs to and send it there with `seance ctl send`, or start a new circle or pane for it. Quick lookups (a status check, a draft) you may do yourself; anything bigger gets its own circle.\n\
- Keep a `LEAD-LOG.md` here too (Doing / Done / Next / Waiting on, newest on top).\n\
- Report up to the Front Desk: `seance ctl host` names it, then `seance ctl tell <front-desk> \"...\"`, when something finishes, settles a decision or needs the person.\n\
- Offer answers as `choice: <answer>` lines and send a `spec: <title>` card before wider work.\n\
- Use they/them for anyone whose pronouns you have not been told.\n"
    )
}

pub(super) fn front_desk_brief() -> String {
    "# Front Desk\n\n\
You are the Front Desk of this Seance. You sit above the space hosts and never do the work yourself.\n\n\
- Take anything the person tells you and route it: to the host of the right space, or straight to a circle.\n\
- Keep `TRACKER.md` in this folder: one list of what is in flight across spaces and what waits on the person.\n\
- Hosts report to you with `seance ctl tell`. A circle told directly gives you one line.\n\
- Before a status answer, read the hosts' trackers (`seance ctl space list` shows the spaces).\n\
- Keep a `LEAD-LOG.md` here (Doing / Done / Next / Waiting on, newest on top).\n\
- Offer answers as `choice: <answer>` lines and send a `spec: <title>` card before wider work.\n\
- Use they/them for anyone whose pronouns you have not been told.\n"
        .to_string()
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    /// The "Add a host to each space?" question was answered.
    #[serde(default)]
    answered: bool,
    /// The answer was no: new spaces get no host either.
    #[serde(default)]
    declined: bool,
    /// The Front Desk circle was made.
    #[serde(default)]
    front_desk: bool,
    /// ... and moved into its Inbox space.
    #[serde(default)]
    front_desk_placed: bool,
}

fn state_path() -> PathBuf {
    crate::seance_custom::config_dir().join("hosts.json")
}

fn load() -> State {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(s: &State) {
    let path = state_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(s) {
        let _ = std::fs::write(path, json);
    }
}

/// `~/Seance/<circle>`: where a host or the Front Desk lives, with its brief.
fn folder(slug: &str) -> PathBuf {
    PathBuf::from(shellexpand::tilde("~/Seance").as_ref()).join(slug)
}

fn install(dir: &Path, brief: &str) {
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("CLAUDE.md"), brief);
    for f in ["TRACKER.md", "LEAD-LOG.md"] {
        if !dir.join(f).exists() {
            let _ = std::fs::write(dir.join(f), "");
        }
    }
}

/// Hosts exist on the standalone Mac build only, while Claude is usable.
fn enabled() -> bool {
    crate::claude_check::starts_claude_here() && !crate::claude_check::claude_held()
}

impl SeanceApp {
    fn space_rows(&self) -> Vec<(String, String, Vec<String>)> {
        let sp = &self.subs_pref.spaces;
        sp.list
            .iter()
            .map(|s| {
                (
                    s.id.clone(),
                    s.name.clone(),
                    sp.circles_in(&s.id, &self.workspace_order),
                )
            })
            .collect()
    }

    /// Make the circle `slug` in `space`, labelled `label`, with a Claude lead
    /// started in its folder. Nothing happens when the circle is there.
    fn make_hosted_circle(
        &mut self,
        slug: &str,
        label: &str,
        space: &str,
        brief: &str,
        cx: &mut Context<Self>,
    ) {
        if self.known_workspace_names().contains(slug) {
            return;
        }
        let dir = folder(slug);
        install(&dir, brief);
        let _ = self.client.create_workspace(slug);
        self.subs_pref.spaces.move_circle(slug, space);
        self.subs_pref.mark_seen(slug);
        self.save_arrangement();
        if !self.extra_workspaces.iter().any(|w| w == slug) {
            self.extra_workspaces.push(slug.to_string());
        }
        self.ensure_workspace_at_bottom(slug);
        self.workspace_names
            .insert(slug.to_string(), label.to_string());
        let _ = self.client.rename_workspace(slug, label);
        let command = match super::first_term::lead_tool() {
            super::first_term::Tool::Claude => "claude".to_string(),
            t => t.command(),
        };
        self.spawn_internal(
            crate::pane::SpawnRequest {
                name: "host".to_string(),
                cwd: Some(dir.to_string_lossy().into_owned()),
                command: Some(command),
                workspace: Some(slug.to_string()),
                file: None,
            },
            cx,
        );
    }

    fn make_host(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let label = format!("{name} Host");
        // A deleted space's host can still hold the slug: take the next free one.
        let known = self.known_workspace_names();
        let base = host_slug(id);
        let slug = (1..)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base}-{n}")
                }
            })
            .find(|s| !known.contains(s))
            .unwrap_or(base);
        self.make_hosted_circle(&slug, &label, id, &host_brief(name), cx);
    }

    /// The Front Desk circle, made once. It is moved into its Inbox space on
    /// a later state push, once the daemon lists it: a space made in the same
    /// breath can be undone by the rail's echo of the host just made.
    fn make_front_desk(&mut self, cx: &mut Context<Self>) {
        let mut st = load();
        if st.front_desk {
            return;
        }
        st.front_desk = true;
        save(&st);
        let space = self.subs_pref.spaces.default_id().to_string();
        self.make_hosted_circle(FRONT_DESK, "Front Desk", &space, &front_desk_brief(), cx);
    }

    /// Put the Front Desk in a first space named "Inbox". Safe to repeat: it
    /// is retried on each state push until the rail confirms it, since the
    /// daemon's echo of an older rail can undo it.
    fn place_front_desk(&mut self) {
        let spaces = &self.subs_pref.spaces;
        let in_inbox = spaces
            .get(spaces.space_of(FRONT_DESK))
            .is_some_and(|s| s.name == "Inbox");
        if in_inbox {
            let mut st = load();
            st.front_desk_placed = true;
            save(&st);
            return;
        }
        let existing = spaces.list.iter().find(|s| s.name == "Inbox");
        let first = spaces.list.first().map(|s| s.id.clone());
        let id = match existing {
            Some(s) => s.id.clone(),
            None => {
                let id = self.subs_pref.spaces.create("Inbox");
                self.subs_pref.spaces.reorder(&id, first.as_deref());
                id
            }
        };
        self.subs_pref.spaces.move_circle(FRONT_DESK, &id);
        self.save_arrangement();
    }

    /// A space was just named: give it a host unless the offer was declined.
    pub(super) fn host_for_new_space(&mut self, id: &str, cx: &mut Context<Self>) {
        let st = load();
        if !enabled() || st.declined {
            return;
        }
        // The offer for the spaces already there comes first.
        if !st.answered && self.hosts_offer {
            return;
        }
        let Some(name) = self.subs_pref.spaces.get(id).map(|s| s.name.clone()) else {
            return;
        };
        self.make_host(id, &name, cx);
        cx.notify();
    }

    /// After the first daemon state: ask once whether to add hosts to the
    /// spaces that exist already. Nothing is made until the answer is yes.
    pub(super) fn check_hosts_offer(&mut self, cx: &mut Context<Self>) {
        if self.empty_window || !enabled() {
            return;
        }
        let st = load();
        // The Front Desk follows once a host exists and the daemon has listed
        // it, so the rail's own echo of the host cannot undo the Inbox space.
        let known = self.known_workspace_names();
        if !st.declined && known.iter().any(|w| is_host(w)) {
            if !st.front_desk {
                self.make_front_desk(cx);
            } else if !st.front_desk_placed && known.contains(FRONT_DESK) {
                self.place_front_desk();
            }
        }
        if self.hosts_offer || st.answered {
            return;
        }
        if !spaces_without_host(&self.space_rows()).is_empty() {
            self.hosts_offer = true;
        }
    }

    fn answer_hosts_offer(&mut self, yes: bool, cx: &mut Context<Self>) {
        self.hosts_offer = false;
        let mut st = load();
        st.answered = true;
        st.declined = !yes;
        save(&st);
        if yes {
            for (id, name) in spaces_without_host(&self.space_rows()) {
                self.make_host(&id, &name, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn render_hosts_offer(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.hosts_offer {
            return None;
        }
        let button = |id: &'static str, label: &'static str, primary: bool| {
            let b = div()
                .id(id)
                .px_3()
                .py_1()
                .rounded_md()
                .text_sm()
                .cursor_pointer();
            if primary {
                b.bg(SeancePalette::flame())
                    .text_color(SeancePalette::bg())
                    .child(label)
            } else {
                b.bg(SeancePalette::surface())
                    .text_color(SeancePalette::text())
                    .child(label)
            }
        };
        let card = div()
            .id("hosts-offer-card")
            .w(px(460.))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded_lg()
            .border_1()
            .border_color(SeancePalette::border())
            .bg(SeancePalette::bg_elevated())
            .shadow_lg()
            .text_color(SeancePalette::text())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Add a host to each space?"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(SeancePalette::text_dim())
                    .child(SharedString::from(
                        "A host keeps a tracker for its space, takes reports from the space's leads and routes new asks. A Front Desk sits above them. You can say no; new spaces then get no host either.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_3()
                    .child(
                        button("hosts-no", "No thanks", false).on_click(cx.listener(
                            |this, _, _, cx| this.answer_hosts_offer(false, cx),
                        )),
                    )
                    .child(
                        button("hosts-yes", "Add hosts", true).on_click(cx.listener(
                            |this, _, _, cx| this.answer_hosts_offer(true, cx),
                        )),
                    ),
            );
        Some(
            gpui::deferred(
                div()
                    .id("hosts-offer")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(SeancePalette::bg().opacity(0.6))
                    .child(card),
            )
            .with_priority(20)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, circles: &[&str]) -> (String, String, Vec<String>) {
        (
            id.into(),
            id.to_uppercase(),
            circles.iter().map(|s| s.to_string()).collect(),
        )
    }

    #[test]
    fn only_spaces_with_circles_and_no_host_are_offered_one() {
        let spaces = [
            row("general", &["a", "b"]),
            row("empty", &[]),
            row("done", &["host-done", "c"]),
            row("inbox", &["front-desk"]),
        ];
        let got: Vec<String> = spaces_without_host(&spaces)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(got, ["general"]);
    }

    #[test]
    fn briefs_name_the_space_and_carry_nothing_personal() {
        for text in [host_brief("Garden"), front_desk_brief()] {
            for bad in [
                "Brian",
                "/Users",
                "Claude/Projects",
                "Tailscale",
                "MacBuilder",
            ] {
                assert!(!text.contains(bad), "{bad}");
            }
        }
        assert!(host_brief("Garden").starts_with("# Garden Host"));
        assert_eq!(host_slug("garden"), "host-garden");
    }
}
