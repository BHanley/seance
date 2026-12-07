//! Which pane is serving which port: pure parsers over `lsof` (macOS), `ss`
//! (Linux) and `ps`, so the rule is testable without a running server. The
//! daemon runs the commands (`daemon/portwatch.rs`) and feeds them here.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

/// A port a pane's process is listening on, and what is serving it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ListenPort {
    pub port: u16,
    /// "vite", "next", "python": a known dev server, else the program name.
    pub name: String,
    /// The daemon's machine ("XPS") and the phone link, filled by the daemon.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub machine: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub link: String,
}

/// Ports from here up are the OS's ephemeral range (Linux starts at 32768,
/// macOS at 49152): helpers' private ports, not something to preview.
const EPHEMERAL: u16 = 32768;

/// This machine's name: `SEANCE_MACHINE` when set (a host name like
/// "devbox" says nothing to the person reading it), else [`machine_label`].
pub fn machine_name(set: Option<&str>, os: &str, hostname: &str) -> String {
    match set.map(str::trim) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => machine_label(os, hostname),
    }
}

/// A machine's short name as panes and menus say it: "Mac" on macOS, else
/// the first label of its host name in capitals ("xps.local" → "XPS").
pub fn machine_label(os: &str, hostname: &str) -> String {
    if os == "macos" {
        return "Mac".into();
    }
    hostname
        .split('.')
        .next()
        .unwrap_or(hostname)
        .to_ascii_uppercase()
}

/// The phone link for a port: the daemon machine's MagicDNS name, plain http
/// (the forward is a bare TCP hop bound to the tailnet address).
pub fn phone_url(dns: &str, port: u16) -> String {
    format!("http://{}:{port}/", dns.trim_end_matches('.'))
}

/// A loopback link as the phone reaches it: `http://localhost:5173/x` →
/// `http://<magicdns>:5173/x`. None for anything not on loopback.
pub fn phone_link(dns: &str, url: &str) -> Option<String> {
    let rest = ["http://localhost:", "http://127.0.0.1:"]
        .iter()
        .find_map(|p| url.strip_prefix(p))?;
    Some(format!("http://{}:{rest}", dns.trim_end_matches('.')))
}

/// The port of a `http://localhost:<port>/` or `http://127.0.0.1:<port>/` link.
pub fn loopback_port(url: &str) -> Option<u16> {
    let rest = ["http://localhost:", "http://127.0.0.1:"]
        .iter()
        .find_map(|p| url.strip_prefix(p))?;
    rest.split(['/', '?', '#']).next()?.parse().ok()
}

/// The port of a `http://localhost:<port>/` link (what "Open on Mac" sends).
pub fn localhost_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://localhost:")?;
    rest.split(['/', '?', '#']).next()?.parse().ok()
}

fn port_of(addr: &str) -> Option<u16> {
    addr.rsplit_once(':')?.1.parse().ok()
}

/// `lsof -nP -iTCP -sTCP:LISTEN -F pn`: `p<pid>` then `n<addr>:<port>` lines.
pub fn parse_lsof(out: &str) -> Vec<(u32, u16)> {
    let mut pid = None;
    let mut found = Vec::new();
    for line in out.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().ok();
        } else if let (Some(n), Some(pid)) = (line.strip_prefix('n'), pid) {
            if let Some(port) = port_of(n) {
                found.push((pid, port));
            }
        }
    }
    found
}

/// `ss -ltnpH`: the local address is the 4th column, owners are
/// `users:(("node",pid=1234,fd=20),...)`.
pub fn parse_ss(out: &str) -> Vec<(u32, u16)> {
    let mut found = Vec::new();
    for line in out.lines() {
        let Some(port) = line.split_whitespace().nth(3).and_then(port_of) else {
            continue;
        };
        for part in line.split("pid=").skip(1) {
            if let Ok(pid) = part.split([',', ')']).next().unwrap_or("").parse() {
                found.push((pid, port));
            }
        }
    }
    found
}

/// `ps -A -o pid=,ppid=,args=`: pid → (parent, command line).
pub fn parse_ps(out: &str) -> HashMap<u32, (u32, String)> {
    out.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let ppid = words.next()?.parse().ok()?;
            Some((pid, (ppid, words.collect::<Vec<_>>().join(" "))))
        })
        .collect()
}

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Claude Code listens on private ports of its own; those aren't servers.
fn is_agent(args: &str) -> bool {
    let argv0 = base(args.split_whitespace().next().unwrap_or(""));
    argv0 == "claude" || args.contains("/claude/versions/") || args.contains("claude-code")
}

/// What to call the server: a known dev server named anywhere on its command
/// line, else the program.
pub fn server_name(args: &str) -> String {
    const KNOWN: &[&str] = &[
        "vite",
        "next",
        "nuxt",
        "astro",
        "webpack",
        "remix",
        "storybook",
        "parcel",
        "jekyll",
        "hugo",
        "rails",
        "puma",
        "uvicorn",
        "gunicorn",
        "flask",
        "http.server",
    ];
    let words: Vec<&str> = args.split_whitespace().map(base).collect();
    for k in KNOWN {
        if words
            .iter()
            .any(|w| w == k || w.starts_with(&format!("{k}.")) && *k != "http.server")
        {
            return k.to_string();
        }
    }
    if args.contains("http.server") {
        return "http.server".into();
    }
    words.first().map(|w| w.to_string()).unwrap_or_default()
}

/// Each pane's listening ports. `roots` maps a pane's child pid to the pane;
/// a listener belongs to the pane whose root it descends from.
pub fn pane_ports(
    listening: &[(u32, u16)],
    procs: &HashMap<u32, (u32, String)>,
    roots: &HashMap<u32, String>,
) -> BTreeMap<String, Vec<ListenPort>> {
    let mut out: BTreeMap<String, Vec<ListenPort>> = BTreeMap::new();
    for &(pid, port) in listening {
        if port == 0 || port >= EPHEMERAL {
            continue;
        }
        let args = procs.get(&pid).map(|p| p.1.as_str()).unwrap_or("");
        if is_agent(args) {
            continue;
        }
        let mut cur = pid;
        for _ in 0..64 {
            if let Some(pane) = roots.get(&cur) {
                let ports = out.entry(pane.clone()).or_default();
                if !ports.iter().any(|p| p.port == port) {
                    ports.push(ListenPort {
                        port,
                        name: server_name(args),
                        ..Default::default()
                    });
                    ports.sort();
                }
                break;
            }
            match procs.get(&cur) {
                Some((ppid, _)) if *ppid != cur && *ppid > 1 => cur = *ppid,
                _ => break,
            }
        }
    }
    out
}

type Started = Vec<(String, ListenPort)>;

/// What started and stopped between two readings, per pane.
pub fn diff(
    old: &HashMap<String, Vec<ListenPort>>,
    new: &BTreeMap<String, Vec<ListenPort>>,
) -> (Started, Started) {
    let gone = |a: &Vec<ListenPort>, b: Option<&Vec<ListenPort>>, pane: &str| -> Started {
        a.iter()
            .filter(|p| !b.is_some_and(|b| b.iter().any(|q| q.port == p.port)))
            .map(|p| (pane.to_string(), p.clone()))
            .collect()
    };
    let started = new
        .iter()
        .flat_map(|(pane, ports)| gone(ports, old.get(pane), pane))
        .collect();
    let mut stopped: Started = old
        .iter()
        .flat_map(|(pane, ports)| gone(ports, new.get(pane), pane))
        .collect();
    stopped.sort();
    (started, stopped)
}

/// The line Invoke turns into the thread's "is serving" card:
/// `serve: web · zsh on the XPS :5173 (vite) http://xps…:5173/`.
/// A pane name's own machine chip ("lead · XPS") isn't said twice.
pub fn serve_line(pane_name: &str, machine: &str, lp: &ListenPort, url: &str) -> String {
    let name = match pane_name.rsplit_once(" · ") {
        Some((base, chip)) if chip.eq_ignore_ascii_case(machine) => base,
        _ => pane_name,
    };
    format!(
        "serve: {name} on the {machine} :{} ({}) {url}",
        lp.port, lp.name
    )
    .trim_end()
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_reports_each_start_and_stop_once() {
        let lp = |port| ListenPort {
            port,
            name: "vite".into(),
            ..Default::default()
        };
        let old = HashMap::from([("web".to_string(), vec![lp(5173)])]);
        let same = BTreeMap::from([("web".to_string(), vec![lp(5173)])]);
        assert_eq!(diff(&old, &same), (vec![], vec![]));
        let moved = BTreeMap::from([("web".to_string(), vec![lp(5174)])]);
        assert_eq!(
            diff(&old, &moved),
            (
                vec![("web".into(), lp(5174))],
                vec![("web".into(), lp(5173))]
            )
        );
        assert_eq!(
            diff(&old, &BTreeMap::new()).1,
            vec![("web".into(), lp(5173))]
        );
        assert_eq!(
            serve_line("web · zsh · XPS", "XPS", &lp(5173), "http://x:5173/"),
            "serve: web · zsh on the XPS :5173 (vite) http://x:5173/"
        );
    }

    #[test]
    fn machine_names_and_links() {
        assert_eq!(machine_label("macos", "Laptop.local"), "Mac");
        assert_eq!(machine_label("linux", "xps"), "XPS");
        assert_eq!(machine_name(Some("XPS"), "linux", "devbox"), "XPS");
        assert_eq!(machine_name(Some(" "), "linux", "devbox"), "DEVBOX");
        assert_eq!(machine_name(None, "macos", "x"), "Mac");
        assert_eq!(localhost_port("http://localhost:5173/x"), Some(5173));
        assert_eq!(localhost_port("https://localhost:5173/"), None);
        assert_eq!(loopback_port("http://127.0.0.1:8000?a"), Some(8000));
        assert_eq!(loopback_port("http://localhost:5173/x"), Some(5173));
        assert_eq!(
            phone_link("xps.example.ts.net.", "http://localhost:5173/docs?a=1").as_deref(),
            Some("http://xps.example.ts.net:5173/docs?a=1")
        );
        assert_eq!(
            phone_link("x", "http://127.0.0.1:8000/").as_deref(),
            Some("http://x:8000/")
        );
        assert_eq!(phone_link("x", "https://example.com/"), None);
        assert_eq!(
            phone_url("xps.example.ts.net.", 5173),
            "http://xps.example.ts.net:5173/"
        );
    }

    #[test]
    fn reads_lsof_and_ss() {
        let lsof = "p14140\nf55\nn127.0.0.1:5173\nf56\nn[::1]:5173\np719\nf9\nn*:7000\n";
        assert_eq!(
            parse_lsof(lsof),
            vec![(14140, 5173), (14140, 5173), (719, 7000)]
        );
        let ss = "LISTEN 0 511 127.0.0.1:5173 0.0.0.0:* users:((\"node\",pid=1234,fd=20),(\"node\",pid=1240,fd=20))\n\
                  LISTEN 0 4096 [::1]:631 [::]:*\n";
        assert_eq!(parse_ss(ss), vec![(1234, 5173), (1240, 5173)]);
    }

    #[test]
    fn names_the_dev_server() {
        assert_eq!(server_name("node /w/rudle/node_modules/.bin/vite"), "vite");
        assert_eq!(
            server_name("node /w/app/node_modules/next/dist/bin/next dev"),
            "next"
        );
        assert_eq!(
            server_name("/usr/bin/python3 -m http.server 8000"),
            "http.server"
        );
        assert_eq!(server_name("/opt/homebrew/bin/caddy run"), "caddy");
    }

    #[test]
    fn a_listener_belongs_to_the_pane_it_descends_from() {
        let procs = parse_ps(
            "  100     1 /bin/zsh -l\n  200   100 pnpm dev\n  300   200 node /w/node_modules/.bin/vite\n  \
             400   100 /home/u/.local/share/claude/versions/2.1.337\n  500     1 /usr/sbin/sshd\n",
        );
        let roots = HashMap::from([(100, "web".to_string())]);
        let got = pane_ports(
            &[
                (300, 5173),
                (300, 5173),
                (400, 6106),
                (300, 62834),
                (500, 22),
            ],
            &procs,
            &roots,
        );
        assert_eq!(
            got,
            BTreeMap::from([(
                "web".to_string(),
                vec![ListenPort {
                    port: 5173,
                    name: "vite".into(),
                    ..Default::default()
                }]
            )])
        );
    }
}
