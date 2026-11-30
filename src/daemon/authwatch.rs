//! Signed-out watch (Mac hub): every 30 minutes ask `claude auth status` on
//! this Mac, and on the XPS over ssh for Brian's own setup, whether Claude is
//! signed in. No Claude session is needed. A machine that is newly signed out
//! goes to every window ([`GuiEvent::SignedOut`], the corner card) and gets
//! one Chat alert through this Mac's Invoke. It stays quiet until that machine
//! has been seen signed in again. The current list is kept in the state dir
//! so an upgrade or restart doesn't send the alert twice.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use super::SharedEngine;
use crate::claude_check::Auth;
use crate::runtime::protocol::GuiEvent;

const FIRST: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(30 * 60);
const SSH_LIMIT: Duration = Duration::from_secs(25);

/// The machines signed out right now, in the order the card shows them.
static CURRENT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What a window gets when it attaches.
pub fn current() -> Vec<String> {
    CURRENT.lock().map(|c| c.clone()).unwrap_or_default()
}

/// Which machines to ask: this Mac always, the XPS only on Brian's own setup.
pub fn machines(personal: bool) -> Vec<&'static str> {
    if personal {
        vec!["Mac", "XPS"]
    } else {
        vec!["Mac"]
    }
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

pub fn alert_text(machine: &str) -> String {
    format!(
        "Claude on the {machine} is signed out. Press Sign in on the card in Seance on your Mac."
    )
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
                let names = machines(crate::term_config::personal());
                let answers: Vec<(&str, Auth)> = names.iter().map(|m| (*m, ask(m))).collect();
                let (now, new) = step(&known, &answers);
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
                for m in new {
                    send_alert(&alert_text(&m));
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

fn ask(machine: &str) -> Auth {
    let status = if machine == "Mac" {
        crate::claude_signin::find_claude().and_then(|c| crate::claude_signin::fetch_status(&c))
    } else {
        let mut cmd = Command::new("ssh");
        cmd.args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            &machine.to_ascii_lowercase(),
            "claude auth status --json",
        ]);
        crate::claude_signin::capture(cmd, SSH_LIMIT)
            .and_then(|out| crate::claude_signin::parse_status(&out))
    };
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

/// Invoke's alert token (a JSON string). None until Invoke has one.
fn alert_token() -> Option<String> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(".config/seance-chat/alert-token");
    serde_json::from_str::<String>(&std::fs::read_to_string(path).ok()?).ok()
}

/// One Chat alert through this Mac's Invoke. Nothing when Invoke isn't
/// running; the card still shows.
fn send_alert(text: &str) {
    let port = crate::invoke::running_port();
    if port == 0 {
        return;
    }
    let Some(token) = alert_token() else { return };
    let body = serde_json::json!({ "token": token, "text": text }).to_string();
    let mut cmd = Command::new("curl");
    cmd.args([
        "-s",
        "-o",
        "/dev/null",
        "--max-time",
        "90",
        "-H",
        "Content-Type: application/json",
        "--data-binary",
        "@-",
        &format!("http://127.0.0.1:{port}/api/alert"),
    ])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            let _ = stdin.write_all(body.as_bytes());
        }
        let _ = child.wait();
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

    #[test]
    fn the_coworker_build_asks_only_its_mac() {
        assert_eq!(machines(false), vec!["Mac"]);
        assert_eq!(machines(true), vec!["Mac", "XPS"]);
    }

    #[test]
    fn the_alert_names_the_machine() {
        assert_eq!(
            alert_text("XPS"),
            "Claude on the XPS is signed out. Press Sign in on the card in Seance on your Mac."
        );
    }
}
