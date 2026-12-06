//! Undo close: what the daemon remembers about a pane a human closed, and for
//! how long. Pure, so the rules (expiry, which one comes back, the clock text)
//! are tested without an engine.

/// How long a closed pane can be reopened.
pub const UNDO_WINDOW_MS: u64 = 10 * 60 * 1000;
/// Most closed panes kept; the oldest fall off.
const KEEP: usize = 20;

/// Enough of a pane to start it again where it was.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedPane {
    pub slug: String,
    /// "web · zsh": circle label and pane name, as the card shows it.
    pub label: String,
    pub name: String,
    pub workspace: String,
    pub cwd: String,
    pub command: String,
    /// File panes reopen from this path instead of a command.
    pub file: Option<String>,
    /// A Claude or Codex pane resumes this conversation.
    pub agent_session: Option<String>,
    pub tiled: bool,
    /// The pane that sat right after it in its circle, so it returns in place.
    pub before: Option<String>,
    pub closed_at_ms: u64,
}

/// Remember `pane`, dropping expired entries and any older one with its slug.
pub fn remember(list: &mut Vec<ClosedPane>, pane: ClosedPane) {
    prune(list, pane.closed_at_ms);
    list.retain(|p| p.slug != pane.slug);
    list.push(pane);
    if list.len() > KEEP {
        list.remove(0);
    }
}

/// Forget what is older than the window.
pub fn prune(list: &mut Vec<ClosedPane>, now_ms: u64) {
    list.retain(|p| now_ms.saturating_sub(p.closed_at_ms) < UNDO_WINDOW_MS);
}

/// Take the closed pane named `slug`, or the newest when `slug` is None.
pub fn take(list: &mut Vec<ClosedPane>, slug: Option<&str>, now_ms: u64) -> Option<ClosedPane> {
    prune(list, now_ms);
    let idx = match slug {
        Some(s) => list.iter().rposition(|p| p.slug == s)?,
        None => list.len().checked_sub(1)?,
    };
    Some(list.remove(idx))
}

/// "9:48" left of the window, never below 0:00.
pub fn time_left(closed_at_ms: u64, now_ms: u64) -> String {
    let left = UNDO_WINDOW_MS.saturating_sub(now_ms.saturating_sub(closed_at_ms));
    let secs = left.div_ceil(1000);
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(slug: &str, at: u64) -> ClosedPane {
        ClosedPane {
            slug: slug.into(),
            label: format!("web · {slug}"),
            name: slug.into(),
            workspace: "web".into(),
            cwd: "~".into(),
            command: "bash -l".into(),
            file: None,
            agent_session: None,
            tiled: true,
            before: None,
            closed_at_ms: at,
        }
    }

    #[test]
    fn the_newest_comes_back_first_and_only_once() {
        let mut l = Vec::new();
        remember(&mut l, pane("a", 1_000));
        remember(&mut l, pane("b", 2_000));
        assert_eq!(take(&mut l, None, 3_000).unwrap().slug, "b");
        assert_eq!(take(&mut l, None, 3_000).unwrap().slug, "a");
        assert!(take(&mut l, None, 3_000).is_none());
    }

    #[test]
    fn a_named_pane_comes_back_whatever_its_age_order() {
        let mut l = Vec::new();
        remember(&mut l, pane("a", 1_000));
        remember(&mut l, pane("b", 2_000));
        assert_eq!(take(&mut l, Some("a"), 3_000).unwrap().slug, "a");
        assert!(take(&mut l, Some("nope"), 3_000).is_none());
    }

    #[test]
    fn nothing_comes_back_after_ten_minutes() {
        let mut l = Vec::new();
        remember(&mut l, pane("a", 0));
        assert!(take(&mut l.clone(), None, UNDO_WINDOW_MS - 1).is_some());
        assert!(take(&mut l, None, UNDO_WINDOW_MS).is_none());
    }

    #[test]
    fn closing_the_same_slug_twice_keeps_one() {
        let mut l = Vec::new();
        remember(&mut l, pane("a", 1_000));
        remember(&mut l, pane("a", 5_000));
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].closed_at_ms, 5_000);
    }

    #[test]
    fn the_clock_counts_down_to_zero() {
        assert_eq!(time_left(0, 12_000), "9:48");
        assert_eq!(time_left(0, 0), "10:00");
        assert_eq!(time_left(0, UNDO_WINDOW_MS + 5_000), "0:00");
    }
}
