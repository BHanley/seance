//! Port preview: which pane is serving which port, and the phone's way in.
//!
//! Every [`EVERY`] the poller lists listening TCP ports (`lsof` on macOS, `ss`
//! on Linux) and the process tree (`ps`), unlocked, and hands the result to
//! `Engine::ingest_ports` (`seance_core::ports` holds the rules). A port goes
//! on the tailnet only when someone picks "Open on phone" for it
//! (`Engine::want_phone`): then a plain TCP forward, bound only to this
//! machine's tailnet address on the same port, hands each connection to
//! loopback, so the phone reaches `http://<magicdns>:<port>`; it closes when
//! the port stops. No Tailscale config is touched: binding to the 100.x
//! address is what keeps it tailnet-only.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::{Duration, Instant};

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

/// A phone that drops off mid-connection (sleep, network change) never sends
/// a FIN; keepalive finds it within minutes, and the long read timeout is the
/// backstop. It is long on purpose: a dev server's live-reload socket sits idle.
const IDLE: Duration = Duration::from_secs(60 * 60);

fn keepalive(s: &TcpStream) {
    use std::os::fd::AsRawFd;
    let on: libc::c_int = 1;
    let idle: libc::c_int = 60;
    #[cfg(target_os = "macos")]
    let idle_opt = libc::TCP_KEEPALIVE;
    #[cfg(not(target_os = "macos"))]
    let idle_opt = libc::TCP_KEEPIDLE;
    let len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: valid fd for the stream's lifetime, pointers to live c_ints.
    unsafe {
        let fd = s.as_raw_fd();
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_KEEPALIVE,
            (&on as *const libc::c_int).cast(),
            len,
        );
        libc::setsockopt(
            fd,
            libc::IPPROTO_TCP,
            idle_opt,
            (&idle as *const libc::c_int).cast(),
            len,
        );
    }
    let _ = s.set_read_timeout(Some(IDLE));
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    keepalive(&from);
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
}

/// The server on this machine's loopback: 127.0.0.1, else ::1 (vite on
/// Node 17+ often binds only `[::1]` for `localhost`).
fn dial_local(port: u16) -> std::io::Result<TcpStream> {
    TcpStream::connect(("127.0.0.1", port)).or_else(|_| TcpStream::connect(("::1", port)))
}

/// Listen on `ip:port`, hand each connection to the same port on loopback.
fn open_forward(ip: IpAddr, port: u16) -> Result<Forward, String> {
    let listener = TcpListener::bind((ip, port)).map_err(|e| e.to_string())?;
    serve_forward(listener, port).ok_or_else(|| "no thread".into())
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
                        if let Ok(server) = dial_local(upstream) {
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

/// Open what `want` holds and close the rest. Reconciling, not reacting: a
/// bind that lost a race (the old daemon still holding it during an upgrade)
/// is retried on the next pass.
fn reconcile(
    net: Option<IpAddr>,
    want: &std::collections::BTreeSet<u16>,
    forwards: &mut HashMap<u16, Forward>,
    failed: &mut HashSet<u16>,
) {
    forwards.retain(|p, _| want.contains(p));
    failed.retain(|p| want.contains(p));
    let Some(ip) = net else { return };
    for &port in want {
        if forwards.contains_key(&port) {
            continue;
        }
        match open_forward(ip, port) {
            Ok(f) => {
                forwards.insert(port, f);
                failed.remove(&port);
            }
            // Said once per port, not every pass.
            Err(e) if failed.insert(port) => {
                eprintln!("[seance] port preview: can't listen on {ip}:{port}: {e}")
            }
            Err(_) => {}
        }
    }
}

pub fn start_port_watch(engine: SharedEngine) {
    let machine = crate::sysopen::this_machine();
    let (poke, poked) = std::sync::mpsc::channel();
    if let Ok(mut eng) = engine.lock() {
        eng.port_poke = Some(poke);
    }
    std::thread::Builder::new()
        .name("seance-port-watch".into())
        .spawn(move || {
            let mut net: Option<(IpAddr, String)> = None;
            let mut forwards: HashMap<u16, Forward> = HashMap::new();
            let mut failed: HashSet<u16> = HashSet::new();
            loop {
                // Tailscale may come up after the daemon does: keep asking.
                if net.is_none() {
                    net = tailnet();
                    if let (Some(n), Ok(mut eng)) = (&net, engine.lock()) {
                        eng.tailnet_dns = Some(n.1.clone());
                        // Re-read every port so its link and serve line carry the name.
                        eng.pane_ports.clear();
                    }
                }
                let ip = net.as_ref().map(|n| n.0);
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
                let want = match engine.lock() {
                    Ok(mut eng) => eng.ingest_ports(now, &machine),
                    Err(_) => return,
                };
                reconcile(ip, &want, &mut forwards, &mut failed);
                // Until the next poll, a pick for the phone opens its forward at once.
                let next = Instant::now() + EVERY;
                while let Some(left) = next.checked_duration_since(Instant::now()) {
                    match poked.recv_timeout(left) {
                        Ok(()) => {
                            let want = match engine.lock() {
                                Ok(eng) => eng.phone_ports.clone(),
                                Err(_) => return,
                            };
                            reconcile(ip, &want, &mut forwards, &mut failed);
                        }
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => {
                            std::thread::sleep(left);
                            break;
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
    fn the_forward_reaches_a_server_on_ipv6_loopback() {
        let Ok(upstream) = TcpListener::bind("[::1]:0") else {
            return;
        };
        let up_port = upstream.local_addr().unwrap().port();
        if TcpListener::bind(("127.0.0.1", up_port)).is_err() {
            return;
        }
        std::thread::spawn(move || {
            let (mut s, _) = upstream.accept().unwrap();
            s.write_all(b"six").unwrap();
        });
        let front = TcpListener::bind("127.0.0.1:0").unwrap();
        let front_port = front.local_addr().unwrap().port();
        let _fwd = serve_forward(front, up_port).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", front_port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut got = String::new();
        c.read_to_string(&mut got).unwrap();
        assert_eq!(got, "six");
    }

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
