//! Signed-out watch (Mac hub): every 30 minutes ask `claude auth status` on
//! this Mac whether Claude is signed in. No Claude session is needed. A newly
//! signed-out Mac goes to every window ([`GuiEvent::SignedOut`], the corner
//! card) until it has been seen signed in again. The current list is kept in
//! the state dir across restarts. This line has no Invoke, so no Chat alert.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use super::SharedEngine;
use crate::runtime::protocol::GuiEvent;

const FIRST: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(30 * 60);

/// One machine's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    LoggedIn,
    LoggedOut,
    /// The probe timed out or printed something unreadable.
    Unknown,
}

/// The machines signed out right now, in the order the card shows them.
static CURRENT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a window gets when it attaches.
pub fn current() -> Vec<String> {
    CURRENT.lock().map(|c| c.clone()).unwrap_or_default()
}

/// One round of answers against the machines already known to be signed out.
/// Signed in clears a machine, an answer that can't be read keeps what was
/// known, and a machine that wasn't signed out before is new (alert it).
pub fn step(prev: &BTreeSet<String>, answers: &[(&str, Auth)]) -> (BTreeSet<String>, Vec<String>) {
    let mut now = prev.clone();
    let mut new = Vec::new();
    for (name, auth) in answers {
        match auth {
            Auth::LoggedOut => {
                if now.insert(name.to_string()) {
                    new.push(name.to_string());
                }
            }
            Auth::LoggedIn => {
                now.remove(*name);
            }
            Auth::Unknown => {}
        }
    }
    (now, new)
}

pub fn start_auth_watch(engine: SharedEngine) {
    // The Mac's own hub only: a thin client asks its hub, Linux has none.
    if !cfg!(target_os = "macos") || crate::ACTIVE_TUNNEL.get().is_some() {
        return;
    }
    std::thread::Builder::new()
        .name("seance-auth-watch".into())
        .spawn(move || {
            let mut known = load();
            set_current(&known);
            std::thread::sleep(FIRST);
            loop {
                let names = ["Mac"];
                let answers: Vec<(&str, Auth)> = names.iter().map(|m| (*m, ask())).collect();
                let (now, _) = step(&known, &answers);
                if now != known {
                    known = now;
                    save(&known);
                    set_current(&known);
                    if let Ok(mut e) = engine.lock() {
                        e.broadcast(GuiEvent::SignedOut {
                            machines: current(),
                        });
                    }
                }
                std::thread::sleep(EVERY);
            }
        })
        .ok();
}

fn set_current(known: &BTreeSet<String>) {
    if let Ok(mut c) = CURRENT.lock() {
        // Mac first, then the rest by name.
        let mut v: Vec<String> = known.iter().cloned().collect();
        v.sort_by_key(|m| (m != "Mac", m.clone()));
        *c = v;
    }
}

fn ask() -> Auth {
    let status =
        crate::claude_signin::find_claude().and_then(|c| crate::claude_signin::fetch_status(&c));
    match status {
        Some(s) if s.logged_in => Auth::LoggedIn,
        Some(_) => Auth::LoggedOut,
        None => Auth::Unknown,
    }
}

fn state_file() -> Option<PathBuf> {
    crate::state::state_dir()
        .ok()
        .map(|d| d.join("signed-out.json"))
}

fn load() -> BTreeSet<String> {
    state_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save(known: &BTreeSet<String>) {
    if let (Some(p), Ok(json)) = (state_file(), serde_json::to_string(known)) {
        let _ = crate::runtime::engine::helpers::atomic_write_bytes(&p, json.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_sign_out_alerts_once_until_signed_in_again() {
        let (now, new) = step(
            &set(&[]),
            &[("Mac", Auth::LoggedIn), ("XPS", Auth::LoggedOut)],
        );
        assert_eq!(now, set(&["XPS"]));
        assert_eq!(new, vec!["XPS".to_string()]);
        // Still signed out on the next check: no second alert.
        let (now, new) = step(&now, &[("Mac", Auth::LoggedIn), ("XPS", Auth::LoggedOut)]);
        assert_eq!(now, set(&["XPS"]));
        assert!(new.is_empty());
        // Signed in again clears it, and the next sign-out alerts again.
        let (now, _) = step(&now, &[("XPS", Auth::LoggedIn)]);
        assert!(now.is_empty());
        let (_, new) = step(&now, &[("XPS", Auth::LoggedOut)]);
        assert_eq!(new, vec!["XPS".to_string()]);
    }

    #[test]
    fn an_unreadable_answer_changes_nothing() {
        // The XPS is off or ssh failed: what was known stays.
        let (now, new) = step(&set(&["XPS"]), &[("XPS", Auth::Unknown)]);
        assert_eq!(now, set(&["XPS"]));
        assert!(new.is_empty());
        let (now, new) = step(&set(&[]), &[("XPS", Auth::Unknown)]);
        assert!(now.is_empty() && new.is_empty());
    }
}
