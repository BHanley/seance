//! Where `seance open` lands: which window is watching, and which browser
//! profile a link belongs in. Pure, so the routing is testable without a GUI.

/// What `seance open` was handed.
#[derive(Debug, PartialEq, Eq)]
pub enum OpenTarget {
    Url(String),
    File(String),
}

/// A scheme (`https:`, `mailto:`) makes it a URL; anything else is a file path.
pub fn classify(target: &str) -> OpenTarget {
    let scheme_len = target.find(':').unwrap_or(0);
    let is_url = scheme_len > 1
        && target.starts_with(|c: char| c.is_ascii_alphabetic())
        && target[..scheme_len]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if is_url {
        OpenTarget::Url(target.to_string())
    } else {
        OpenTarget::File(target.to_string())
    }
}

/// Links a phone browser may be handed: web and mail only, never `javascript:`.
pub fn is_web_link(target: &str) -> bool {
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|p| target.len() > p.len() && target[..p.len()].eq_ignore_ascii_case(p))
}

/// A web link to this machine itself (`http://localhost:8085/cb`). Login flows
/// (gcloud, npm, claude) redirect here, so it must open where the pane runs.
pub fn is_loopback_url(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or("");
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    matches!(host, "localhost" | "127.0.0.1")
}

/// The window to open on: the one with the newest human activity (input or
/// focus). `(window id, activity tick)`; None when nothing is connected.
pub fn pick_viewer<'a>(windows: &[(&'a str, u64)]) -> Option<&'a str> {
    windows
        .iter()
        .max_by_key(|(_, tick)| *tick)
        .map(|(id, _)| *id)
}

const WORK_HOSTS: &[&str] = &[
    "ridewithgps.com",
    "github.com",
    "notion.so",
    "iterable.com",
    "amplitude.com",
    "slack.com",
    "docs.google.com",
    "forms.google.com",
    "drive.google.com",
];

/// True for ridewithgps.com and the work tools the work Chrome profile is signed in to.
pub fn is_work_url(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    WORK_HOSTS
        .iter()
        .any(|w| host == *w || host.ends_with(&format!(".{w}")))
}

/// The Chrome profile folder signed in to a work account, from
/// `(folder name, signed-in email)` pairs. Folders sort so the answer is stable.
pub fn work_profile(profiles: &[(String, String)]) -> Option<String> {
    let mut hits: Vec<&String> = profiles
        .iter()
        .filter(|(_, email)| email.to_ascii_lowercase().ends_with("@ridewithgps.com"))
        .map(|(dir, _)| dir)
        .collect();
    hits.sort();
    hits.first().map(|d| (*d).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_urls_and_files() {
        assert_eq!(
            classify("https://a.com/x"),
            OpenTarget::Url("https://a.com/x".into())
        );
        assert_eq!(
            classify("mailto:a@b.c"),
            OpenTarget::Url("mailto:a@b.c".into())
        );
        assert_eq!(
            classify("/tmp/a:b.png"),
            OpenTarget::File("/tmp/a:b.png".into())
        );
        assert_eq!(classify("C:/x"), OpenTarget::File("C:/x".into()));
        assert_eq!(classify("notes.md"), OpenTarget::File("notes.md".into()));
        // A leading dash is never a scheme, so it can't pose as one.
        assert_eq!(classify("-a:b"), OpenTarget::File("-a:b".into()));
    }

    #[test]
    fn phone_links_are_web_only() {
        assert!(is_web_link("https://a.com"));
        assert!(is_web_link("HTTP://a.com"));
        assert!(is_web_link("mailto:a@b.c"));
        assert!(!is_web_link("javascript:alert(1)"));
        assert!(!is_web_link("/tmp/x.png"));
        assert!(!is_web_link("https://"));
    }

    #[test]
    fn loopback_links_stay_local() {
        assert!(is_loopback_url("http://localhost:8085/cb?code=1"));
        assert!(is_loopback_url("HTTP://127.0.0.1/x"));
        assert!(is_loopback_url("https://localhost"));
        assert!(!is_loopback_url("https://localhost.evil.com/x"));
        assert!(!is_loopback_url("http://a@localhost.evil.com/"));
        assert!(!is_loopback_url("https://example.com/?u=http://localhost"));
        assert!(!is_loopback_url("mailto:a@localhost"));
    }

    #[test]
    fn newest_activity_wins() {
        assert_eq!(pick_viewer(&[("w1", 3), ("w2", 9), ("w3", 5)]), Some("w2"));
        assert_eq!(pick_viewer(&[]), None);
    }

    #[test]
    fn work_vs_personal() {
        assert!(is_work_url("https://ridewithgps.com/routes/1"));
        assert!(is_work_url("https://acme.slack.com/archives/C1"));
        assert!(is_work_url("http://stage-pr1.ridewithgps.com:3000/x"));
        assert!(!is_work_url("https://example.com/?u=github.com"));
        assert!(!is_work_url("https://notgithub.com"));
        assert!(!is_work_url("https://github.com.evil.io"));
        assert!(!is_work_url("mailto:a@ridewithgps.com"));
    }

    #[test]
    fn finds_work_profile() {
        let p = |d: &str, e: &str| (d.to_string(), e.to_string());
        let list = [
            p("Default", "me@gmail.com"),
            p("Profile 1", "rider@ridewithgps.com"),
        ];
        assert_eq!(work_profile(&list), Some("Profile 1".into()));
        assert_eq!(work_profile(&list[..1]), None);
    }
}
