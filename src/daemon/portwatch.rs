//! Port preview: which pane is serving which port, and the phone's way in.
//!
//! Every [`EVERY`] the poller lists listening TCP ports (`lsof` on macOS, `ss`
//! on Linux) and the process tree (`ps`), unlocked, and hands the result to
//! `Engine::ingest_ports` (`seance_core::ports` holds the rules). For each
//! port that starts, it opens a plain TCP forward bound only to this
//! machine's tailnet address on the same port, to 127.0.0.1, so the phone
//! reaches `http://<magicdns>:<port>`; it closes when the port stops. No
//! Tailscale config is touched: binding to the 100.x address is what keeps
//! it tailnet-only.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use super::SharedEngine;

const EVERY: Duration = Duration::from_secs(3);

fn run(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn listening() -> Vec<(u32, u16)> {
    if cfg!(target_os = "macos") {
        seance_core::ports::parse_lsof(&run("lsof", &["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pn"]))
    } else {
        seance_core::ports::parse_ss(&run("ss", &["-ltnpH"]))
    }
}

/// This machine's tailnet address and MagicDNS name, if it is on Tailscale.
fn tailnet() -> Option<(IpAddr, String)> {
    let cli = [
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/bin/tailscale",
    ]
    .into_iter()
    .chain(["/Applications/Tailscale.app/Contents/MacOS/Tailscale"])
    .find(|p| std::path::Path::new(p).is_file())?;
    let ip = run(cli, &["ip", "-4"])
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()?;
    let status: serde_json::Value = serde_json::from_str(&run(cli, &["status", "--json"])).ok()?;
    let dns = status["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    (!dns.is_empty()).then(|| (ip, dns.to_string()))
}

/// One port's tailnet forward; dropping it stops the accept loop.
struct Forward(Arc<AtomicBool>);

impl Drop for Forward {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
}

/// Listen on `ip:port`, hand each connection to 127.0.0.1:`port`.
fn open_forward(ip: IpAddr, port: u16) -> Option<Forward> {
    let listener = TcpListener::bind((ip, port))
        .map_err(|e| eprintln!("[seance] port preview: can't listen on {ip}:{port}: {e}"))
        .ok()?;
    serve_forward(listener, port)
}

fn serve_forward(listener: TcpListener, upstream: u16) -> Option<Forward> {
    listener.set_nonblocking(true).ok()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    std::thread::Builder::new()
        .name(format!("seance-port-{upstream}"))
        .spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let _ = client.set_nonblocking(false);
                        if let Ok(server) = TcpStream::connect(("127.0.0.1", upstream)) {
                            if let (Ok(c2), Ok(s2)) = (client.try_clone(), server.try_clone()) {
                                pipe(client, s2);
                                pipe(server, c2);
                            }
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(150))
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(500)),
                }
            }
        })
        .ok()?;
    Some(Forward(stop))
}

pub fn start_port_watch(engine: SharedEngine) {
    let machine = crate::sysopen::this_machine();
    std::thread::Builder::new()
        .name("seance-port-watch".into())
        .spawn(move || {
            let net = tailnet();
            if let Ok(mut eng) = engine.lock() {
                eng.tailnet_dns = net.as_ref().map(|n| n.1.clone());
            }
            let mut forwards: HashMap<u16, Forward> = HashMap::new();
            loop {
                std::thread::sleep(EVERY);
                let roots: HashMap<u32, String> = match engine.lock() {
                    Ok(eng) => eng.pane_roots(),
                    Err(_) => return,
                };
                let now = if roots.is_empty() {
                    Default::default()
                } else {
                    let procs =
                        seance_core::ports::parse_ps(&run("ps", &["-A", "-o", "pid=,ppid=,args="]));
                    seance_core::ports::pane_ports(&listening(), &procs, &roots)
                };
                let (up, down) = match engine.lock() {
                    Ok(mut eng) => eng.ingest_ports(now, &machine),
                    Err(_) => return,
                };
                for port in down {
                    forwards.remove(&port);
                }
                if let Some((ip, _)) = net {
                    for port in up {
                        if let Some(f) = open_forward(ip, port) {
                            forwards.insert(port, f);
                        }
                    }
                }
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn the_forward_carries_both_directions() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_port = upstream.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = upstream.accept().unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).unwrap();
            s.write_all(b"pong").unwrap();
        });
        let front = TcpListener::bind("127.0.0.1:0").unwrap();
        let front_port = front.local_addr().unwrap().port();
        let _fwd = serve_forward(front, up_port).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", front_port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        c.write_all(b"ping").unwrap();
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        assert_eq!(got, "pong");
    }
}
