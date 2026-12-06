//! Undo close, daemon side: remember a pane a human closes, start it again on
//! request. The rules for what is kept and for how long are `seance_core::undo`.

use super::agent_session::launch_with_session;
use super::helpers::now_ms;
use super::{Engine, SpawnSpec, DEFAULT_COMMAND};
use crate::runtime::protocol::GuiEvent;
use seance_core::undo::{self, ClosedPane};

impl Engine {
    /// Call just before a human-closed pane is killed. Tells every window so
    /// one can offer the undo card.
    pub(super) fn remember_closed(&mut self, slug: &str) {
        let Some(idx) = self.panes.iter().position(|p| p.slug == slug) else {
            return;
        };
        let p = &self.panes[idx];
        // Closing a circle's last pane takes the circle with it, so there is
        // nothing to come back to.
        if !self
            .panes
            .iter()
            .any(|o| o.workspace == p.workspace && o.slug != p.slug)
        {
            return;
        }
        let before = self
            .panes
            .get(idx + 1)
            .filter(|n| n.workspace == p.workspace)
            .map(|n| n.slug.clone());
        let closed = ClosedPane {
            slug: p.slug.clone(),
            label: format!("{} · {}", self.workspace_label(&p.workspace), p.name),
            name: p.name.clone(),
            workspace: p.workspace.clone(),
            cwd: p.cwd.clone(),
            command: p.command.clone(),
            file: p.file.clone(),
            agent_session: p.agent_session.clone(),
            tiled: p.tiled,
            before,
            closed_at_ms: now_ms(),
        };
        let ev = GuiEvent::PaneClosed {
            slug: closed.slug.clone(),
            label: closed.label.clone(),
        };
        undo::remember(&mut self.closed, closed);
        self.broadcast(ev);
    }

    /// Start a closed pane again in its circle, in its old spot. `slug` empty
    /// = the newest. Returns the new pane's slug, None when nothing is left to
    /// reopen (expired, already back).
    pub(super) fn reopen_closed(&mut self, slug: &str, window_id: &str) -> Option<String> {
        let want = Some(slug).filter(|s| !s.is_empty());
        let c = undo::take(&mut self.closed, want, now_ms())?;
        let command = match (&c.file, &c.agent_session) {
            (Some(_), _) => None,
            (None, Some(id)) => Some(launch_with_session(&c.command, &c.cwd, id)),
            // A plain shell goes back through the default launch (its rc file).
            (None, None) => Some(c.command.clone()).filter(|cmd| cmd != DEFAULT_COMMAND),
        };
        let spawned = self.spawn(SpawnSpec {
            name: c.name.clone(),
            cwd: Some(c.cwd.clone()),
            command,
            workspace: Some(c.workspace.clone()),
            tiled: c.tiled,
            resume: false,
            file: c.file.clone(),
        });
        let new_slug = match spawned {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[seance daemon] reopen {}: {e}", c.slug);
                self.broadcast(GuiEvent::ClosedGone { slug: c.slug });
                return None;
            }
        };
        if let Some(b) = c.before.as_deref() {
            if self
                .panes
                .iter()
                .any(|p| p.slug == b && p.workspace == c.workspace)
            {
                self.reorder_pane(&new_slug, &c.workspace, Some(b));
            }
        }
        self.persist();
        self.show_spawned(window_id, &c.workspace, &new_slug);
        self.broadcast(GuiEvent::ClosedGone { slug: c.slug });
        self.push_state_to_all();
        Some(new_slug)
    }
}
