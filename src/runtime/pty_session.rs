//! Custom PTY + alacritty Term session — gpui-free, handoff-friendly.
//!
//! We deliberately do **not** use alacritty's `Pty` type for ownership: its
//! `Drop` always SIGHUPs the child. For graceful daemon upgrade we need to
//! release the master FD without killing the process. Our owner dups the FD
//! and forgets the handle (or adopts an FD from SCM_RIGHTS).

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use alacritty_terminal::{
    event::{Event as AlacEvent, EventListener},
    grid::{Dimensions, Scroll},
    index::{Column, Line},
    sync::FairMutex,
    term::{cell::Flags, ClipboardType, Config, Term, TermMode},
    vte::ansi::{Color as AnsiColor, NamedColor, Processor, Rgb as AlacRgb},
};
use anyhow::{bail, Context as _, Result};
use seance_core::schemes::TermColors;

use super::snapshot::{CellSnap, GhostSnap, GridSnapshot};
use super::upgrade_in_progress;

const SCROLL_HISTORY: usize = 10_000;

/// Hands every session its own number. A pane that sleeps and wakes gets a
/// new session under the same slug, and the old PTY's exit can land after the
/// new one is running; the number is how the daemon tells the two apart.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Events surfaced to the engine / GUI broadcaster.
#[derive(Clone, Debug)]
pub enum SessionEvent {
    Wakeup {
        slug: String,
    },
    /// Delayed re-attempt after a throttled grid push (so the final frame
    /// after a spinner burst still lands).
    FlushGrid {
        slug: String,
    },
    /// Guaranteed FULL frame (post-kick repaint, damage desync recovery).
    ///
    /// `window` scopes it to the connection that asked: an attach only leaves
    /// *that* window without a base, and promoting the frame for everyone is
    /// how a remote window ended up receiving whole grids it already had.
    /// `None` means every connection (a reflow, where no base survives).
    ForceFullGrid {
        slug: String,
        window: Option<String>,
    },
    Title {
        slug: String,
        title: Option<String>,
    },
    Exited {
        slug: String,
        /// [`PtySession::generation`] of the session that died.
        generation: u64,
        code: Option<i32>,
    },
    /// Recorder-observed real output for a pane (unix ms). Forwarded from the
    /// recorder thread by the daemon so the engine owns the activity clock.
    ActivityNote {
        slug: String,
        t_ms: u64,
    },
    /// The throttle window for a pane's preview line ran out.
    FlushLine {
        slug: String,
    },
    /// BEL from the pane's program.
    Bell {
        slug: String,
    },
    /// OSC 9 / OSC 777 desktop notification (scraped on the I/O thread by
    /// `osc_notify::OscNotifyScraper`; alacritty drops these sequences).
    Notify {
        slug: String,
        title: String,
        body: String,
    },
    /// OSC 52 clipboard write from the pane's program.
    ClipboardStore {
        slug: String,
        text: String,
    },
}

struct Listener {
    slug: String,
    generation: u64,
    tx: Sender<SessionEvent>,
    /// Write-back path for OSC replies / PtyWrite (must reach the PTY).
    write_tx: IoSender,
    title: Arc<Mutex<Option<String>>>,
    last_bell: Mutex<Option<std::time::Instant>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: AlacEvent) {
        match event {
            AlacEvent::Wakeup => {
                let _ = self.tx.send(SessionEvent::Wakeup {
                    slug: self.slug.clone(),
                });
            }
            AlacEvent::Title(t) => {
                *self.title.lock().unwrap() = Some(t.clone());
                let _ = self.tx.send(SessionEvent::Title {
                    slug: self.slug.clone(),
                    title: Some(t),
                });
            }
            AlacEvent::ResetTitle => {
                *self.title.lock().unwrap() = None;
                let _ = self.tx.send(SessionEvent::Title {
                    slug: self.slug.clone(),
                    title: None,
                });
            }
            AlacEvent::ChildExit(status) => {
                let _ = self.tx.send(SessionEvent::Exited {
                    slug: self.slug.clone(),
                    generation: self.generation,
                    code: status.code(),
                });
            }
            AlacEvent::Exit => {
                let _ = self.tx.send(SessionEvent::Exited {
                    slug: self.slug.clone(),
                    generation: self.generation,
                    code: None,
                });
            }
            // Claude (and others) probe palette via OSC to pick a dark theme.
            // Ignoring these makes colors look wrong vs ghostty/alacritty.
            AlacEvent::ColorRequest(index, formatter) => {
                let rgb = color_for_index(index);
                self.write_tx
                    .send(IoMsg::Write(formatter(rgb).into_bytes()));
            }
            AlacEvent::PtyWrite(s) => {
                self.write_tx.send(IoMsg::Write(s.into_bytes()));
            }
            AlacEvent::Bell => {
                // One per second at most: `yes $'\a'` must not flood every
                // connection's event queue.
                let now = std::time::Instant::now();
                let mut last = self.last_bell.lock().unwrap();
                if last.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                    *last = Some(now);
                    let _ = self.tx.send(SessionEvent::Bell {
                        slug: self.slug.clone(),
                    });
                }
            }
            AlacEvent::ClipboardStore(ClipboardType::Clipboard, text) => {
                let _ = self.tx.send(SessionEvent::ClipboardStore {
                    slug: self.slug.clone(),
                    text,
                });
            }
            AlacEvent::ClipboardLoad(_, formatter) => {
                // Best-effort empty clipboard (GUI owns the real clipboard).
                self.write_tx.send(IoMsg::Write(formatter("").into_bytes()));
            }
            _ => {}
        }
    }
}

struct Dims {
    cols: u16,
    rows: u16,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Spawn configuration for a new session.
pub struct SpawnConfig {
    pub command: String,
    pub cwd: PathBuf,
    pub env: HashMap<String, String>,
    pub cols: u16,
    pub rows: u16,
}

/// Adopted PTY from a graceful upgrade (master FD + child pid).
pub struct AdoptedPty {
    pub master_fd: OwnedFd,
    pub child_pid: u32,
    pub cols: u16,
    pub rows: u16,
    pub title: Option<String>,
    pub ghost: Option<GhostSnap>,
    /// The program had bracketed paste on. The new emulator starts blank and
    /// the program won't ask again, so a paste would type each newline as Enter.
    pub bracketed_paste: bool,
}

enum IoMsg {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Shutdown { kill_child: bool },
}

/// Sender half of the io thread's mailbox plus its wake pipe. The io thread
/// blocks in `poll(2)` on the PTY master + the wake pipe; every enqueue pokes
/// the pipe so writes reach the PTY immediately instead of on the next poll
/// tick (the old loop slept 8ms per iteration — that sleep WAS the typing
/// latency floor: up to 8ms to write the key + up to 8ms to read the echo).
#[derive(Clone)]
struct IoSender {
    tx: Sender<IoMsg>,
    wake: Arc<OwnedFd>,
}

impl IoSender {
    fn send(&self, msg: IoMsg) {
        let _ = self.tx.send(msg);
        // Non-blocking pipe; a full pipe already guarantees a pending wake.
        let b = [1u8];
        unsafe {
            libc::write(self.wake.as_raw_fd(), b.as_ptr() as *const libc::c_void, 1);
        }
    }
}

/// One live terminal session.
pub struct PtySession {
    pub slug: String,
    /// This session's spawn number (see [`NEXT_GENERATION`]). Its `Exited`
    /// carries it.
    pub generation: u64,
    term: Arc<FairMutex<Term<Listener>>>,
    io_tx: IoSender,
    _io_thread: Option<JoinHandle<()>>,
    // Session-side owner of the child handle; the actual reap happens on the io
    // thread's clone. Held (not read) so the `Child` isn't solely owned by a
    // detached thread — keep the RAII refcount intact.
    #[allow(dead_code)]
    child: Arc<Mutex<Option<Child>>>,
    child_pid: Arc<Mutex<Option<u32>>>,
    master_fd: Arc<Mutex<Option<RawFd>>>,
    title: Arc<Mutex<Option<String>>>,
    pub ghost: Arc<Mutex<Option<GhostSnap>>>,
    /// Last actor/origin that wrote stdin to this PTY (for causal tint).
    /// Values: `human` | `agent:<slug>` | `cli` | `propose` | …
    pub last_input_origin: Arc<Mutex<Option<String>>>,
    rev: AtomicU64,
    /// Bumped when the text itself changes (output, resize), not on scrolling:
    /// the key that keeps a find from rescanning 10k lines per scroll tick.
    content_rev: Arc<AtomicU64>,
    /// The last find's matches, as (grid line, first column, width).
    search_cache: Mutex<Option<SearchCache>>,
    exited: Arc<AtomicBool>,
    cols: Arc<Mutex<u16>>,
    rows: Arc<Mutex<u16>>,
    /// When true, Drop will not SIGHUP (upgrade handoff took the FD).
    handoff_release: AtomicBool,
    /// I/O thread has finished handoff transfer (master FD is solely in `master_fd`).
    io_released: Arc<AtomicBool>,
}

impl PtySession {
    pub fn spawn(
        slug: String,
        config: SpawnConfig,
        event_tx: Sender<SessionEvent>,
    ) -> Result<Self> {
        let cols = config.cols.max(2);
        let rows = config.rows.max(2);

        let (master, slave) = open_pty(cols, rows)?;
        let master_raw = master.as_raw_fd();

        let mut cmd = Command::new("/bin/bash");
        cmd.arg("-lc")
            .arg(format!("exec {}", config.command))
            .current_dir(&config.cwd)
            .stdin(unsafe { Stdio::from_raw_fd(slave.try_clone()?.into_raw_fd()) })
            .stdout(unsafe { Stdio::from_raw_fd(slave.try_clone()?.into_raw_fd()) })
            .stderr(unsafe { Stdio::from_raw_fd(slave.into_raw_fd()) })
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            // Force 24-bit color in chalk/supports-color/ink (claude uses these).
            .env("FORCE_COLOR", "3");
        // Panes are HUMAN terminals. The daemon may have been (re)started by
        // an agent session (`seance upgrade` from a claude shell) whose
        // environment disables interactivity for its own subprocesses —
        // scrub those so `git log` pages and prompts behave normally. A pane
        // whose user genuinely wants these sets them in their own shell rc.
        for var in [
            "PAGER",
            "GIT_PAGER",
            "SYSTEMD_PAGER",
            "GIT_TERMINAL_PROMPT",
            "CI",
            "DEBIAN_FRONTEND",
            "NO_COLOR",
        ] {
            cmd.env_remove(var);
        }
        for (k, v) in &config.env {
            cmd.env(k, v);
        }
        // New session, controlling tty = slave (already set as stdio).
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                // Set controlling terminal.
                if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1 {
                    // Non-fatal on some systems.
                }
                Ok(())
            });
        }

        let child = cmd.spawn().context("spawn shell in pty")?;
        let pid = child.id();
        // Close our copy of slave — child has it.
        // (slave was moved into Stdio)

        set_nonblocking(master_raw)?;

        Self::from_parts(
            slug,
            master,
            Some(child),
            Some(pid),
            cols,
            rows,
            None,
            None,
            event_tx,
        )
    }

    pub fn adopt(
        slug: String,
        adopted: AdoptedPty,
        event_tx: Sender<SessionEvent>,
    ) -> Result<Self> {
        let master_raw = adopted.master_fd.as_raw_fd();
        set_nonblocking(master_raw)?;
        let cols = adopted.cols.max(2);
        let rows = adopted.rows.max(2);
        let bracketed_paste = adopted.bracketed_paste;
        let session = Self::from_parts(
            slug,
            adopted.master_fd,
            None, // child handle lost across upgrade; we track pid only
            Some(adopted.child_pid),
            cols,
            rows,
            adopted.title,
            adopted.ghost,
            event_tx,
        )?;
        // Fresh alacritty Term is empty; the child PTY still has its TUI state
        // but will not repaint until SIGWINCH. Bounce winsize so Claude/etc
        // redraw into the new emulator (otherwise GUI stays black until the
        // human manually resizes a pane).
        if bracketed_paste {
            let mut parser: Processor = Processor::new();
            parser.advance(&mut *session.term.lock(), b"\x1b[?2004h");
        }
        session.kick_redraw();
        Ok(session)
    }

    /// Force the child process group to repaint (SIGWINCH via TIOCSWINSZ bounce).
    /// Safe to call anytime; used after handoff adopt and GUI re-attach.
    pub fn kick_redraw(&self) {
        let (cols, rows) = self.size();
        let cols = cols.max(2);
        let rows = rows.max(2);
        // Same-size ioctl is often a no-op for SIGWINCH — bounce row count.
        let alt = if rows > 2 { rows - 1 } else { rows + 1 };
        self.resize(cols, alt);
        let io_tx = self.io_tx.clone();
        let cols = cols;
        let rows = rows;
        thread::spawn(move || {
            // Let the I/O thread apply the bounce before restoring.
            thread::sleep(Duration::from_millis(30));
            io_tx.send(IoMsg::Resize { cols, rows });
        });
    }

    /// Move the seeded palette from `old` to `new` after a scheme switch. A
    /// slot the program set itself (OSC 4/10/11) no longer matches `old`, so
    /// it is left alone: a program's own colors survive a theme change.
    pub fn retheme(&self, old: &TermColors, new: &TermColors) {
        let mut term = self.term.lock();
        let cur = term.colors();
        let seeded = |slot: usize, was: u32| cur[slot].is_none_or(|c| pack_rgb(c) == was);
        let mut seq = String::new();
        for i in 0..16 {
            if seeded(i, old.ansi[i]) {
                push_osc_color(&mut seq, &format!("4;{i}"), new.ansi[i]);
            }
        }
        if seeded(NamedColor::Foreground as usize, old.fg) {
            push_osc_color(&mut seq, "10", new.fg);
        }
        if seeded(NamedColor::Background as usize, old.bg) {
            push_osc_color(&mut seq, "11", new.bg);
        }
        let mut parser: Processor = Processor::new();
        parser.advance(&mut *term, seq.as_bytes());
    }

    fn from_parts(
        slug: String,
        master: OwnedFd,
        child: Option<Child>,
        child_pid: Option<u32>,
        cols: u16,
        rows: u16,
        title_init: Option<String>,
        ghost: Option<GhostSnap>,
        event_tx: Sender<SessionEvent>,
    ) -> Result<Self> {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        let title = Arc::new(Mutex::new(title_init));
        // I/O channel first so the Term listener can write OSC replies back.
        let (tx, io_rx) = mpsc::channel::<IoMsg>();
        let (wake_r, wake_w) = make_wake_pipe()?;
        let io_tx = IoSender {
            tx,
            wake: Arc::new(wake_w),
        };
        let listener = Listener {
            slug: slug.clone(),
            generation,
            tx: event_tx.clone(),
            write_tx: io_tx.clone(),
            title: title.clone(),
            last_bell: Mutex::new(None),
        };

        let dims = Dims { cols, rows };
        let term_config = Config {
            scrolling_history: SCROLL_HISTORY,
            ..Config::default()
        };
        let mut term = Term::new(term_config, &dims, listener);
        // Seed the palette through the public parser so Named/Indexed colors
        // resolve before the client issues OSC. Without this, cells painted as
        // "default fg" stay monochrome and Claude's logo never gets orange.
        seed_term_palette(&mut term);
        let term = Arc::new(FairMutex::new(term));

        let master_file = File::from(master);
        let master_fd_slot = Arc::new(Mutex::new(Some(master_file.as_raw_fd())));
        // Keep File in the thread.
        let child = Arc::new(Mutex::new(child));
        let child_pid = Arc::new(Mutex::new(child_pid));
        let exited = Arc::new(AtomicBool::new(false));
        let io_released = Arc::new(AtomicBool::new(false));
        let cols_a = Arc::new(Mutex::new(cols));
        let rows_a = Arc::new(Mutex::new(rows));

        let term_io = Arc::clone(&term);
        let child_io = Arc::clone(&child);
        let child_pid_io = Arc::clone(&child_pid);
        let exited_io = Arc::clone(&exited);
        let io_released_io = Arc::clone(&io_released);
        let content_rev = Arc::new(AtomicU64::new(0));
        let content_rev_io = Arc::clone(&content_rev);
        let slug_io = slug.clone();
        let event_tx_io = event_tx;
        let master_fd_slot_io = Arc::clone(&master_fd_slot);
        let cols_io = Arc::clone(&cols_a);
        let rows_io = Arc::clone(&rows_a);

        let io_thread = thread::Builder::new()
            .name(format!("pty-{slug}"))
            .spawn(move || {
                io_loop(
                    master_file,
                    master_fd_slot_io,
                    term_io,
                    io_rx,
                    wake_r,
                    child_io,
                    child_pid_io,
                    exited_io,
                    io_released_io,
                    content_rev_io,
                    slug_io,
                    generation,
                    event_tx_io,
                    cols_io,
                    rows_io,
                );
            })
            .context("spawn pty io thread")?;

        Ok(Self {
            slug,
            generation,
            term,
            io_tx,
            _io_thread: Some(io_thread),
            child,
            child_pid,
            master_fd: master_fd_slot,
            title,
            ghost: Arc::new(Mutex::new(ghost)),
            last_input_origin: Arc::new(Mutex::new(None)),
            rev: AtomicU64::new(1),
            content_rev,
            search_cache: Mutex::new(None),
            exited,
            cols: cols_a,
            rows: rows_a,
            handoff_release: AtomicBool::new(false),
            io_released,
        })
    }

    pub fn is_running(&self) -> bool {
        !self.exited.load(Ordering::SeqCst)
    }

    pub fn title(&self) -> Option<String> {
        self.title.lock().unwrap().clone()
    }

    pub fn child_pid(&self) -> Option<u32> {
        *self.child_pid.lock().unwrap()
    }

    pub fn size(&self) -> (u16, u16) {
        (*self.cols.lock().unwrap(), *self.rows.lock().unwrap())
    }

    /// Nothing drawn on the visible screen — what a Term adopted across a
    /// handoff looks like until the child repaints.
    pub fn screen_blank(&self) -> bool {
        let term = self.term.lock();
        let grid = term.grid();
        let cols = grid.columns();
        (0..grid.screen_lines() as i32).all(|l| {
            let row = &grid[Line(l)];
            (0..cols).all(|c| matches!(row[Column(c)].c, ' ' | '\0'))
        })
    }

    pub fn write_bytes(&self, bytes: Vec<u8>) {
        self.io_tx.send(IoMsg::Write(bytes));
    }

    /// Record who last wrote stdin (for causal tint + event origin).
    pub fn set_input_origin(&self, origin: impl Into<String>) {
        *self.last_input_origin.lock().unwrap() = Some(origin.into());
    }

    pub fn input_origin(&self) -> Option<String> {
        self.last_input_origin.lock().unwrap().clone()
    }

    pub fn bracketed_paste_on(&self) -> bool {
        self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn paste(&self, text: &str) {
        if self.bracketed_paste_on() {
            let mut bytes = Vec::with_capacity(text.len() + 12);
            bytes.extend_from_slice(b"\x1b[200~");
            bytes.extend_from_slice(text.replace('\x1b', "").as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            self.write_bytes(bytes);
        } else {
            self.write_bytes(text.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
        }
    }

    pub fn inject(&self, text: String, submit: bool) {
        self.paste(&text);
        if submit {
            let tx = self.io_tx.clone();
            // Multi-line paste (esp. grok) sometimes needs a second Enter;
            // agents tolerate an extra CR at an empty prompt.
            let extra_enter = text.contains('\n');
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(180));
                tx.send(IoMsg::Write(b"\r".to_vec()));
                if extra_enter {
                    thread::sleep(Duration::from_millis(80));
                    tx.send(IoMsg::Write(b"\r".to_vec()));
                }
            });
        }
    }

    /// Enter for text already sitting in an agent's composer. Claude's footer
    /// (background-agent list) can hold focus and eat a bare Enter ("Cannot
    /// open agents — you have unsent text"); a typed key hands focus back to
    /// the composer, and space+backspace leaves its text unchanged. Enter goes
    /// in a separate write so the TUI can't read the three bytes as a paste.
    pub fn resubmit(&self) {
        self.write_bytes(b" \x7f".to_vec());
        let tx = self.io_tx.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(120));
            tx.send(IoMsg::Write(b"\r".to_vec()));
        });
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let cols = cols.max(2);
        let rows = rows.max(2);
        *self.cols.lock().unwrap() = cols;
        *self.rows.lock().unwrap() = rows;
        self.io_tx.send(IoMsg::Resize { cols, rows });
    }

    pub fn scroll_lines(&self, delta: i32) {
        self.term.lock().scroll_display(Scroll::Delta(delta));
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    /// Find `query` in every line of the scrollback. Returns how many matches
    /// there are, which is current, and the ones now on screen. `index` picks
    /// the current match (None = the newest); `reveal` scrolls to show it.
    pub fn search(
        &self,
        query: &str,
        case: bool,
        index: Option<usize>,
        reveal: bool,
    ) -> (usize, usize, Vec<seance_core::protocol::SearchHit>) {
        let needle: Vec<char> = query.chars().collect();
        let mut term = self.term.lock();
        let (rows, history, offset) = {
            let g = term.grid();
            (g.screen_lines(), g.history_size(), g.display_offset())
        };
        // (line, first column, width in columns). Reused until the text changes
        // or the query does, so scrolling doesn't rescan the whole history.
        let rev = self.content_rev.load(Ordering::SeqCst);
        let mut cache = self.search_cache.lock().unwrap();
        let hit = cache
            .as_ref()
            .filter(|c| c.rev == rev && c.case == case && c.needle == needle);
        let all: Vec<(i32, usize, usize)> = match hit {
            Some(c) => c.all.clone(),
            None => {
                let mut all = Vec::new();
                if !needle.is_empty() {
                    let g = term.grid();
                    for line in -(history as i32)..rows as i32 {
                        let (mut chars, mut cols) = (Vec::new(), Vec::new());
                        for col in 0..g.columns() {
                            let cell = &g[Line(line)][Column(col)];
                            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                                chars.push(cell.c);
                                cols.push(col);
                            }
                        }
                        for s in seance_core::search::find_matches(&chars, &needle, case) {
                            let last = s + needle.len() - 1;
                            let wide = chars.get(last).is_some_and(|_| {
                                g[Line(line)][Column(cols[last])]
                                    .flags
                                    .contains(Flags::WIDE_CHAR)
                            });
                            let end = cols[last] + 1 + usize::from(wide);
                            all.push((line, cols[s], end - cols[s]));
                        }
                    }
                }
                *cache = Some(SearchCache {
                    needle: needle.clone(),
                    case,
                    rev,
                    all: all.clone(),
                });
                all
            }
        };
        drop(cache);
        let total = all.len();
        let current = index.map_or(total.saturating_sub(1), |i| i.min(total.saturating_sub(1)));
        if reveal && total > 0 {
            let want = seance_core::search::offset_for(all[current].0, offset, rows, history);
            if want != offset {
                term.scroll_display(Scroll::Delta(want as i32 - offset as i32));
                self.rev.fetch_add(1, Ordering::SeqCst);
            }
        }
        let offset = term.grid().display_offset() as i32;
        let hits = all
            .iter()
            .enumerate()
            .filter_map(|(i, &(line, col, len))| {
                let row = line + offset;
                (0..rows as i32)
                    .contains(&row)
                    .then_some(seance_core::protocol::SearchHit {
                        row: row as u16,
                        col: col as u16,
                        len: len as u16,
                        current: i == current,
                    })
            })
            .collect();
        (total, current, hits)
    }

    pub fn scroll_to_bottom(&self) {
        self.term.lock().scroll_display(Scroll::Bottom);
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    /// Scroll so the last prompt line in scrollback sits at the top of the
    /// view. False when there is none (or it is already on screen at the live
    /// bottom, where there is nothing to scroll to).
    pub fn jump_to_last_prompt(&self) -> bool {
        let mut term = self.term.lock();
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        let mut found = None;
        let text_of = |i: i32| -> String {
            let row = &grid[Line(i)];
            (0..grid.columns()).map(|c| row[Column(c)].c).collect()
        };
        for line_idx in (top..grid.screen_lines() as i32).rev() {
            let text = text_of(line_idx);
            if !seance_core::prompt::is_prompt_line(&text) {
                continue;
            }
            let above = if line_idx > top {
                text_of(line_idx - 1)
            } else {
                String::new()
            };
            if seance_core::prompt::is_sent_prompt(&text, &above) {
                found = Some(line_idx);
                break;
            }
        }
        let Some(line) = found else { return false };
        let want = (-line).max(0);
        let have = grid.display_offset() as i32;
        if want == have {
            return false;
        }
        term.scroll_display(Scroll::Delta(want - have));
        self.rev.fetch_add(1, Ordering::SeqCst);
        true
    }

    pub fn bump_rev(&self) {
        self.rev.fetch_add(1, Ordering::SeqCst);
    }

    /// Resume the frame count above `floor` instead of starting over.
    ///
    /// `rev` is how a client tells a frame it hasn't painted from one it has:
    /// anything not *greater* than the last rev it applied is dropped. Every
    /// session starts counting at 1, which is right for a pane the clients have
    /// never seen — and wrong for one they have, when the session behind it is
    /// replaced (waking a slept pane). There the count has to carry on from
    /// where the old session left off, or every frame the new one produces
    /// reads as stale.
    ///
    /// Never lowers the counter — seeding is a floor, not an assignment.
    pub fn seed_rev(&self, floor: u64) {
        self.rev
            .fetch_max(floor.saturating_add(1), Ordering::SeqCst);
    }

    pub fn rev(&self) -> u64 {
        self.rev.load(Ordering::SeqCst)
    }

    pub fn screen_text(&self, lines: Option<usize>) -> String {
        self.render_text(lines, true)
    }

    /// The live bottom of the screen, ignoring any scrollback a viewer has
    /// scrolled to — what the agent is showing *now* (activity classifier).
    pub fn live_screen_text(&self) -> String {
        self.render_text(None, false)
    }

    fn render_text(&self, lines: Option<usize>, follow_scroll: bool) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let offset = if follow_scroll {
            grid.display_offset() as i32
        } else {
            0
        };
        let mut out: Vec<String> = Vec::with_capacity(grid.screen_lines());
        for line_idx in 0..grid.screen_lines() as i32 {
            let line = Line(line_idx - offset);
            let mut text = String::with_capacity(grid.columns());
            for col in 0..grid.columns() {
                let cell = &grid[line][Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                text.push(cell.c);
            }
            out.push(text.trim_end().to_string());
        }
        while out.last().is_some_and(|l| l.is_empty()) {
            out.pop();
        }
        if let Some(n) = lines {
            let skip = out.len().saturating_sub(n);
            out.drain(..skip);
        }
        out.join("\n")
    }

    pub fn snapshot(&self) -> GridSnapshot {
        let term = self.term.lock();
        let mode = *term.mode();
        let alt_screen = mode.contains(TermMode::ALT_SCREEN);
        let alternate_scroll = mode.contains(TermMode::ALTERNATE_SCROLL);
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        let mouse_mode = mode.intersects(TermMode::MOUSE_MODE);
        let sgr_mouse = mode.contains(TermMode::SGR_MOUSE);
        let grid = term.grid();
        let cols = grid.columns() as u16;
        let rows = grid.screen_lines() as u16;
        let cursor = term.grid().cursor.point;
        let display_offset = grid.display_offset() as i32;
        let colors = term.colors();
        // Once per frame: the fallbacks below would otherwise take the
        // palette lock per cell.
        let pal = term_colors();

        let mut cells = Vec::with_capacity((cols as usize) * (rows as usize));
        let mut hyperlinks: Vec<super::snapshot::HyperlinkSpan> = Vec::new();
        let mut open_link: Option<(u16, u16, String)> = None; // row, col_start, uri
        for line_idx in 0..rows as i32 {
            let line = Line(line_idx - display_offset);
            let row_u = line_idx as u16;
            // close any open link at end of previous row
            if let Some((r, cs, uri)) = open_link.take() {
                hyperlinks.push(super::snapshot::HyperlinkSpan {
                    row: r,
                    col_start: cs,
                    col_end: cols,
                    uri,
                });
            }
            for col in 0..cols as usize {
                let cell = &grid[line][Column(col)];
                let fg = resolve_color(colors, &pal, &cell.fg, cell.flags, false);
                let bg = resolve_color(colors, &pal, &cell.bg, Flags::empty(), true);
                let has_link = cell.hyperlink().map(|h| h.uri().to_string());
                match (&mut open_link, has_link) {
                    (Some((r, cs, uri)), Some(u)) if *r == row_u && *uri == u => {
                        // continue open span
                    }
                    (Some((r, cs, uri)), other) => {
                        hyperlinks.push(super::snapshot::HyperlinkSpan {
                            row: *r,
                            col_start: *cs,
                            col_end: col as u16,
                            uri: uri.clone(),
                        });
                        open_link = other.map(|u| (row_u, col as u16, u));
                    }
                    (None, Some(u)) => {
                        open_link = Some((row_u, col as u16, u));
                    }
                    (None, None) => {}
                }
                let mut underline = cell.flags.contains(Flags::UNDERLINE);
                if cell.hyperlink().is_some() {
                    underline = true;
                }
                cells.push(CellSnap {
                    c: if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                        ' '
                    } else {
                        cell.c
                    },
                    fg,
                    bg,
                    bold: cell.flags.contains(Flags::BOLD),
                    dim: cell.flags.contains(Flags::DIM),
                    italic: cell.flags.contains(Flags::ITALIC),
                    underline,
                    inverse: cell.flags.contains(Flags::INVERSE),
                });
            }
        }
        if let Some((r, cs, uri)) = open_link.take() {
            hyperlinks.push(super::snapshot::HyperlinkSpan {
                row: r,
                col_start: cs,
                col_end: cols,
                uri,
            });
        }

        // cursor relative to visible screen
        let cursor_row = (cursor.line.0 + display_offset).clamp(0, rows as i32 - 1) as u16;
        let cursor_col = (cursor.column.0 as u16).min(cols.saturating_sub(1));

        // Omit `text` on the wire — paint uses `cells`, and serializing the
        // full screen string doubled payload size for no GUI benefit.
        drop(term);

        GridSnapshot {
            pane: self.slug.clone(),
            rev: self.rev(),
            cols,
            rows,
            cursor_col,
            cursor_row,
            cursor_shape_block: true,
            title: self.title(),
            running: self.is_running(),
            cells,
            ghost: self.ghost.lock().unwrap().clone(),
            text: String::new(),
            alt_screen,
            alternate_scroll,
            app_cursor,
            mouse_mode,
            sgr_mouse,
            last_input_origin: self.input_origin(),
            hyperlinks,
        }
    }

    /// Kill the child and stop the I/O thread.
    pub fn shutdown(&self) {
        self.io_tx.send(IoMsg::Shutdown { kill_child: true });
    }

    /// Prepare for handoff: stop I/O without killing the child; return the
    /// master FD for SCM_RIGHTS. After this, the session is inert.
    ///
    /// Ownership transfer: I/O thread moves the master out of its `File` via
    /// `into_raw_fd` (no close), parks the raw fd in `master_fd`, sets
    /// `io_released`. We then take that fd once — **no** concurrent close/dup
    /// race that used to SIGHUP idle shells while busy Claude panes survived.
    pub fn prepare_handoff(&self) -> Result<(OwnedFd, u32)> {
        self.handoff_release.store(true, Ordering::SeqCst);
        self.io_released.store(false, Ordering::SeqCst);
        self.io_tx.send(IoMsg::Shutdown { kill_child: false });
        // Wait until I/O thread has transferred the FD (not merely "slot empty",
        // which never happened on the old handoff path and burned 1s/pane).
        for _ in 0..200 {
            if self.io_released.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if !self.io_released.load(Ordering::SeqCst) {
            bail!("pty I/O thread did not release master fd for handoff in time");
        }
        let raw = self
            .master_fd
            .lock()
            .unwrap()
            .take()
            .context("master fd missing after I/O release")?;
        if raw < 0 {
            bail!("invalid master fd after handoff release");
        }
        // Sole owner now — wrap without dup/close.
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        let pid = self
            .child_pid()
            .filter(|p| *p > 0)
            .context("no valid child pid for handoff")?;
        Ok((owned, pid))
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if self.handoff_release.load(Ordering::SeqCst) || upgrade_in_progress() {
            // Don't kill the child — upgrade owns it now.
            self.io_tx.send(IoMsg::Shutdown { kill_child: false });
            return;
        }
        // No join: the I/O thread hangs up and reaps the child on its own.
        // Sessions drop under the engine lock (kill, sleep), and a child that
        // is slow to exit must not stall every other daemon caller.
        self.shutdown();
    }
}

/// Hang up the pane and reap its child, closing the master before waiting.
///
/// A shell exiting while its tty still has unread output can sit in state E
/// until the master closes, so `wait` before the close can block forever.
/// The tty's foreground group gets the signals too: a job a shell started
/// (claude under zsh) runs in its own group. Still alive after the grace
/// period means SIGKILL.
fn hang_up_and_reap(master: File, child: &Mutex<Option<Child>>, child_pid: &Mutex<Option<u32>>) {
    let pid = child_pid.lock().unwrap().map(|p| p as i32);
    let fg = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
    let groups: Vec<i32> = pid
        .into_iter()
        .chain((fg > 0).then_some(fg))
        .filter(|g| *g > 1)
        .collect();
    let signal_all = |sig| {
        for g in &groups {
            unsafe {
                libc::kill(-g, sig);
            }
        }
    };
    signal_all(libc::SIGHUP);
    drop(master);
    let mut ch = child.lock().unwrap().take();
    let gone = |ch: &mut Option<Child>| match ch {
        Some(c) => !matches!(c.try_wait(), Ok(None)),
        // Adopted after an upgrade: not our child, so probe instead of reap.
        None => pid.is_none_or(|p| unsafe { libc::kill(p, 0) } != 0),
    };
    for _ in 0..40 {
        if gone(&mut ch) {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    signal_all(libc::SIGKILL);
    if let Some(mut c) = ch {
        let _ = c.kill();
        let _ = c.wait();
    }
    *child_pid.lock().unwrap() = None;
}

/// One find's matches, valid while `rev` (the text's revision) is unchanged.
struct SearchCache {
    needle: Vec<char>,
    case: bool,
    rev: u64,
    all: Vec<(i32, usize, usize)>,
}

/// Between writes that follow a paste the PTY couldn't take at once: the
/// delayed Enter must still reach the TUI as its own read, not part of it.
const AFTER_BACKLOG: Duration = Duration::from_millis(180);

/// Input the PTY had no room for yet, in order, one entry per write.
///
/// The master is non-blocking and macOS buffers about 1 KB of input, so a long
/// paste into a slow reader lands in pieces; `write_all` dropped the tail,
/// end-of-paste marker included, and the TUI then swallowed every later key.
#[derive(Default)]
struct Pending {
    writes: std::collections::VecDeque<Vec<u8>>,
    backed_up: bool,
    hold: Option<std::time::Instant>,
}

impl Pending {
    /// Waiting on the PTY to have room (not on the clock).
    fn wants_room(&self) -> bool {
        self.hold.is_none() && !self.writes.is_empty()
    }

    fn flush(&mut self, w: &mut impl Write, now: std::time::Instant) {
        if self.hold.is_some_and(|until| now < until) {
            return;
        }
        self.hold = None;
        while let Some(front) = self.writes.front_mut() {
            match w.write(front) {
                Ok(n) if n > 0 && n < front.len() => {
                    front.drain(..n);
                    self.backed_up = true;
                }
                Ok(n) if n > 0 => {
                    self.writes.pop_front();
                    if self.backed_up {
                        // Stays set until a write finds nothing queued behind.
                        self.backed_up = !self.writes.is_empty();
                        self.hold = Some(now + AFTER_BACKLOG);
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    self.backed_up = true;
                    return;
                }
                // The PTY is gone: nothing will ever take the rest.
                _ => self.writes.clear(),
            }
        }
    }
}

fn io_loop(
    mut master: File,
    master_fd_slot: Arc<Mutex<Option<RawFd>>>,
    term: Arc<FairMutex<Term<Listener>>>,
    io_rx: Receiver<IoMsg>,
    wake_r: OwnedFd,
    child: Arc<Mutex<Option<Child>>>,
    child_pid: Arc<Mutex<Option<u32>>>,
    exited: Arc<AtomicBool>,
    io_released: Arc<AtomicBool>,
    content_rev: Arc<AtomicU64>,
    slug: String,
    generation: u64,
    event_tx: Sender<SessionEvent>,
    cols: Arc<Mutex<u16>>,
    rows: Arc<Mutex<u16>>,
) {
    let mut parser: Processor = Processor::new();
    let mut notify_scraper = crate::runtime::osc_notify::OscNotifyScraper::default();
    let mut buf = [0u8; 65536];
    *master_fd_slot.lock().unwrap() = Some(master.as_raw_fd());
    // Once the master EOFs/errors we stop polling it (a HUP'd fd would spin
    // the poll loop); the loop stays alive on the wake pipe for Shutdown.
    let mut master_open = true;
    let mut pending = Pending::default();

    loop {
        // Prefer control messages (esp. handoff Shutdown) over PTY reads so
        // upgrade never waits behind a busy Claude spinner paint storm.
        loop {
            match io_rx.try_recv() {
                Ok(IoMsg::Write(bytes)) => {
                    pending.writes.push_back(bytes);
                    pending.flush(&mut master, std::time::Instant::now());
                }
                Ok(IoMsg::Resize { cols: c, rows: r }) => {
                    *cols.lock().unwrap() = c;
                    *rows.lock().unwrap() = r;
                    let ws = libc::winsize {
                        ws_row: r,
                        ws_col: c,
                        ws_xpixel: 0,
                        ws_ypixel: 0,
                    };
                    unsafe {
                        libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ, &ws);
                        // Belt-and-suspenders: some kernels skip SIGWINCH when
                        // the winsize is unchanged; always poke the fg pgrp.
                        let pg = libc::tcgetpgrp(master.as_raw_fd());
                        if pg > 0 {
                            let _ = libc::kill(-pg, libc::SIGWINCH);
                        }
                    }
                    let dims = Dims { cols: c, rows: r };
                    term.lock().resize(dims);
                    content_rev.fetch_add(1, Ordering::SeqCst);
                    let _ = event_tx.send(SessionEvent::Wakeup { slug: slug.clone() });
                }
                Ok(IoMsg::Shutdown { kill_child }) => {
                    if kill_child {
                        // The pane's direct child is often a wrapper (codex is a
                        // node shim over a native binary); hang up its whole
                        // session's process group, not just the pid we spawned.
                        *master_fd_slot.lock().unwrap() = None;
                        hang_up_and_reap(master, &child, &child_pid);
                        return;
                    }
                    // Handoff: move FD out of File without closing (into_raw_fd),
                    // park in slot for prepare_handoff. Child keeps running.
                    let raw = master.into_raw_fd();
                    *master_fd_slot.lock().unwrap() = Some(raw);
                    io_released.store(true, Ordering::SeqCst);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    *master_fd_slot.lock().unwrap() = None;
                    hang_up_and_reap(master, &child, &child_pid);
                    return;
                }
            }
        }

        pending.flush(&mut master, std::time::Instant::now());

        // Non-blocking read from PTY.
        if master_open {
            match master.read(&mut buf) {
                Ok(0) => {
                    master_open = false;
                    if !exited.swap(true, Ordering::SeqCst) {
                        let _ = event_tx.send(SessionEvent::Exited {
                            slug: slug.clone(),
                            generation,
                            code: None,
                        });
                    }
                }
                Ok(n) => {
                    {
                        let mut t = term.lock();
                        parser.advance(&mut *t, &buf[..n]);
                        content_rev.fetch_add(1, Ordering::SeqCst);
                    }
                    for (title, body) in notify_scraper.feed(&buf[..n]) {
                        let _ = event_tx.send(SessionEvent::Notify {
                            slug: slug.clone(),
                            title,
                            body,
                        });
                    }
                    let _ = event_tx.send(SessionEvent::Wakeup { slug: slug.clone() });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => {
                    master_open = false;
                    if !exited.swap(true, Ordering::SeqCst) {
                        let _ = event_tx.send(SessionEvent::Exited {
                            slug: slug.clone(),
                            generation,
                            code: None,
                        });
                    }
                }
            }
        }

        // Check child exit.
        if let Some(ch) = child.lock().unwrap().as_mut() {
            match ch.try_wait() {
                Ok(Some(status)) => {
                    if !exited.swap(true, Ordering::SeqCst) {
                        let _ = event_tx.send(SessionEvent::Exited {
                            slug: slug.clone(),
                            generation,
                            code: status.code(),
                        });
                    }
                }
                _ => {}
            }
        } else if let Some(pid) = *child_pid.lock().unwrap() {
            // No Child handle (post-upgrade): poll with waitpid WNOHANG.
            let mut status = 0;
            let r = unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) };
            if r == pid as i32 {
                if !exited.swap(true, Ordering::SeqCst) {
                    let code = if libc::WIFEXITED(status) {
                        Some(libc::WEXITSTATUS(status))
                    } else {
                        None
                    };
                    let _ = event_tx.send(SessionEvent::Exited {
                        slug: slug.clone(),
                        generation,
                        code,
                    });
                }
                *child_pid.lock().unwrap() = None;
            }
        }

        // Event-driven wait: PTY output or a wake-pipe poke returns instantly;
        // the 250ms timeout only bounds child-exit detection for children that
        // die without closing the PTY. This replaces the old 8ms sleep-poll,
        // which put 0–8ms on every PTY write and another 0–8ms on the echo.
        let mut fds = [
            libc::pollfd {
                fd: wake_r.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: master.as_raw_fd(),
                events: if pending.wants_room() {
                    libc::POLLIN | libc::POLLOUT
                } else {
                    libc::POLLIN
                },
                revents: 0,
            },
        ];
        let nfds = if master_open { 2 } else { 1 };
        let wait_ms = pending.hold.map_or(250, |until| {
            let left = until.saturating_duration_since(std::time::Instant::now());
            (left.as_millis() as i32 + 1).min(250)
        });
        unsafe {
            libc::poll(fds.as_mut_ptr(), nfds as libc::nfds_t, wait_ms);
        }
        if fds[0].revents & libc::POLLIN != 0 {
            // Drain all pending pokes — one wake serves any number of sends.
            let mut junk = [0u8; 64];
            loop {
                let r = unsafe {
                    libc::read(
                        wake_r.as_raw_fd(),
                        junk.as_mut_ptr() as *mut libc::c_void,
                        junk.len(),
                    )
                };
                if r < junk.len() as isize {
                    break;
                }
            }
        }
    }
}

/// Non-blocking self-pipe for waking the io thread's `poll(2)`.
///
/// Linux gets atomic `pipe2`; macOS has no pipe2, so flags are set with
/// fcntl after creation (the fork race this opens is harmless here — pane
/// children exec immediately, and a leaked write end only keeps the pipe
/// pollable).
fn make_wake_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(target_os = "linux")]
    {
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            bail!("pipe2 failed: {}", std::io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        if rc != 0 {
            bail!("pipe failed: {}", std::io::Error::last_os_error());
        }
        for fd in fds {
            unsafe {
                let fl = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                let fdfl = libc::fcntl(fd, libc::F_GETFD);
                libc::fcntl(fd, libc::F_SETFD, fdfl | libc::FD_CLOEXEC);
            }
        }
    }
    unsafe { Ok((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
}

fn open_pty(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd)> {
    let mut master: libc::c_int = 0;
    let mut slave: libc::c_int = 0;
    let mut ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut ws,
        )
    };
    if rc != 0 {
        bail!("openpty failed: {}", std::io::Error::last_os_error());
    }
    // Without CLOEXEC every pane inherits the masters of all panes spawned
    // before it, so no pane's tty ever hangs up: a dead daemon, a kill or a
    // sleep then leaves the agent running as an orphan.
    set_cloexec(master);
    set_cloexec(slave);
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    Ok((master, slave))
}

pub(crate) fn set_cloexec(fd: RawFd) {
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFD);
        if fl >= 0 {
            libc::fcntl(fd, libc::F_SETFD, fl | libc::FD_CLOEXEC);
        }
    }
}

fn set_nonblocking(fd: RawFd) -> Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        bail!("fcntl GETFL: {}", std::io::Error::last_os_error());
    }
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
    if rc < 0 {
        bail!("fcntl SETFL: {}", std::io::Error::last_os_error());
    }
    Ok(())
}

/// The active scheme's terminal colors; `None` = `terminal.conf`. Switched
/// at runtime by the daemon (`ctl theme`), so it can't be a `OnceLock`.
static SCHEME_TERM: RwLock<Option<TermColors>> = RwLock::new(None);

/// Switch terminal content colors daemon-wide (`None` = `terminal.conf`).
/// Returns the colors in effect before, so live panes can be reseeded.
pub fn set_term_colors(colors: Option<TermColors>) -> TermColors {
    let old = term_colors();
    *SCHEME_TERM.write().unwrap_or_else(|e| e.into_inner()) = colors;
    old
}

/// Terminal *content* colors in effect: the active scheme's, else
/// `~/.config/seance/terminal.conf` (see `term_config`).
pub fn term_colors() -> TermColors {
    if let Some(t) = *SCHEME_TERM.read().unwrap_or_else(|e| e.into_inner()) {
        return t;
    }
    let c = crate::term_config::get();
    TermColors {
        ansi: c.palette,
        fg: c.foreground,
        bg: c.background,
        cursor: c.cursor,
    }
}

/// Answer OSC color queries (claude probes these to pick its dark theme).
fn color_for_index(index: usize) -> AlacRgb {
    let pal = term_colors();
    let pack = match index {
        0..=15 => pal.ansi[index],
        16..=231 => {
            let i = index - 16;
            let steps = [0u32, 95, 135, 175, 215, 255];
            (steps[i / 36] << 16) | (steps[(i / 6) % 6] << 8) | steps[i % 6]
        }
        232..=255 => {
            let v = (8 + (index - 232) * 10) as u32;
            (v << 16) | (v << 8) | v
        }
        256 => pal.fg,     // foreground
        257 => pal.bg,     // background
        258 => pal.cursor, // cursor
        _ => pal.fg,
    };
    AlacRgb {
        r: ((pack >> 16) & 0xff) as u8,
        g: ((pack >> 8) & 0xff) as u8,
        b: (pack & 0xff) as u8,
    }
}

fn pack_rgb(rgb: AlacRgb) -> u32 {
    ((rgb.r as u32) << 16) | ((rgb.g as u32) << 8) | (rgb.b as u32)
}

fn unpack_rgb(pack: u32) -> AlacRgb {
    AlacRgb {
        r: ((pack >> 16) & 0xff) as u8,
        g: ((pack >> 8) & 0xff) as u8,
        b: (pack & 0xff) as u8,
    }
}

/// Initialize term.colors via OSC so the palette is non-empty from the start.
fn seed_term_palette(term: &mut Term<Listener>) {
    let pal = term_colors();
    let mut seq = String::new();
    for (i, &pack) in pal.ansi.iter().enumerate() {
        push_osc_color(&mut seq, &format!("4;{i}"), pack);
    }
    // OSC 10 default fg, OSC 11 default bg
    push_osc_color(&mut seq, "10", pal.fg);
    push_osc_color(&mut seq, "11", pal.bg);
    let mut parser: Processor = Processor::new();
    parser.advance(term, seq.as_bytes());
}

/// Append `OSC <code> ; rgb:RR/GG/BB ST`.
fn push_osc_color(seq: &mut String, code: &str, pack: u32) {
    let c = unpack_rgb(pack);
    seq.push_str(&format!(
        "\x1b]{code};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}\x1b\\",
        r = c.r,
        g = c.g,
        b = c.b,
    ));
}

fn dim_u32(c: u32) -> u32 {
    let r = ((c >> 16) & 0xff) * 65 / 100;
    let g = ((c >> 8) & 0xff) * 65 / 100;
    let b = (c & 0xff) * 65 / 100;
    (r << 16) | (g << 8) | b
}

/// Resolve a cell color the way alacritty's display does: prefer the term's
/// live palette (OSC-set), then `pal` (the active scheme's, else terminal.conf),
/// with bold→bright for 0..=7.
fn resolve_color(
    colors: &alacritty_terminal::term::color::Colors,
    pal: &TermColors,
    color: &AnsiColor,
    flags: Flags,
    is_bg: bool,
) -> u32 {
    const DEFAULT: u32 = 0xFFFF_FFFF;
    match color {
        AnsiColor::Spec(rgb) => {
            let packed = pack_rgb(*rgb);
            if flags.contains(Flags::DIM) {
                dim_u32(packed)
            } else {
                packed
            }
        }
        AnsiColor::Named(n) => {
            // Bold/dim named variants first (alacritty display does this).
            let named = if flags.contains(Flags::BOLD) && !flags.contains(Flags::DIM) {
                n.to_bright()
            } else if flags.contains(Flags::DIM) {
                n.to_dim()
            } else {
                *n
            };
            // Prefer the live palette (OSC 4/10/11). Claude sets these and then
            // paints with Named Foreground/Background — if we skip the lookup
            // and return a sentinel, the logo/text all go monochrome white.
            if let Some(rgb) = colors[named] {
                return pack_rgb(rgb);
            }
            // Also try the raw named color before bright/dim transform.
            if let Some(rgb) = colors[*n] {
                return pack_rgb(rgb);
            }
            // Default fg/bg with no OSC override → sentinel so the GUI can
            // paint its own default (cool white / dark).
            if matches!(n, NamedColor::Background) && is_bg {
                return DEFAULT;
            }
            if matches!(n, NamedColor::Foreground) && !is_bg {
                return DEFAULT;
            }
            named_fallback(pal, named, is_bg)
        }
        AnsiColor::Indexed(idx) => {
            let mut idx = *idx as usize;
            // Bold on 0..=7 → bright 8..=15.
            if flags.contains(Flags::BOLD) && (0..=7).contains(&idx) {
                idx += 8;
            }
            if let Some(rgb) = colors[idx] {
                let packed = pack_rgb(rgb);
                return if flags.contains(Flags::DIM) {
                    dim_u32(packed)
                } else {
                    packed
                };
            }
            indexed_fallback(pal, idx, flags.contains(Flags::DIM))
        }
    }
}

fn named_fallback(pal: &TermColors, n: NamedColor, is_bg: bool) -> u32 {
    const DEFAULT: u32 = 0xFFFF_FFFF;
    match n {
        NamedColor::Background if is_bg => DEFAULT,
        NamedColor::Foreground if !is_bg => DEFAULT,
        NamedColor::Black => pal.ansi[0],
        NamedColor::Red => pal.ansi[1],
        NamedColor::Green => pal.ansi[2],
        NamedColor::Yellow => pal.ansi[3],
        NamedColor::Blue => pal.ansi[4],
        NamedColor::Magenta => pal.ansi[5],
        NamedColor::Cyan => pal.ansi[6],
        NamedColor::White => pal.ansi[7],
        NamedColor::BrightBlack => pal.ansi[8],
        NamedColor::BrightRed => pal.ansi[9],
        NamedColor::BrightGreen => pal.ansi[10],
        NamedColor::BrightYellow => pal.ansi[11],
        NamedColor::BrightBlue => pal.ansi[12],
        NamedColor::BrightMagenta => pal.ansi[13],
        NamedColor::BrightCyan => pal.ansi[14],
        NamedColor::BrightWhite | NamedColor::BrightForeground => pal.ansi[15],
        NamedColor::Foreground => pal.fg,
        NamedColor::Background => pal.bg,
        NamedColor::Cursor => pal.cursor,
        NamedColor::DimBlack => dim_u32(pal.ansi[0]),
        NamedColor::DimRed => dim_u32(pal.ansi[1]),
        NamedColor::DimGreen => dim_u32(pal.ansi[2]),
        NamedColor::DimYellow => dim_u32(pal.ansi[3]),
        NamedColor::DimBlue => dim_u32(pal.ansi[4]),
        NamedColor::DimMagenta => dim_u32(pal.ansi[5]),
        NamedColor::DimCyan => dim_u32(pal.ansi[6]),
        NamedColor::DimWhite => dim_u32(pal.ansi[7]),
        NamedColor::DimForeground => dim_u32(pal.fg),
    }
}

fn indexed_fallback(pal: &TermColors, idx: usize, dim: bool) -> u32 {
    let packed = match idx {
        0..=15 => pal.ansi[idx],
        16..=231 => {
            let j = idx - 16;
            let steps = [0u32, 95, 135, 175, 215, 255];
            (steps[j / 36] << 16) | (steps[(j / 6) % 6] << 8) | steps[j % 6]
        }
        232..=255 => {
            let v = (8 + (idx - 232) * 10) as u32;
            (v << 16) | (v << 8) | v
        }
        _ => pal.fg,
    };
    if dim {
        dim_u32(packed)
    } else {
        packed
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn input_the_pty_has_no_room_for_is_kept_and_enter_stays_apart() {
        // Takes `1` bytes, then is full until "drained"; records each write.
        struct Tight(Vec<Vec<u8>>, usize);
        impl std::io::Write for Tight {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                if self.1 == 0 {
                    return Err(std::io::ErrorKind::WouldBlock.into());
                }
                let n = b.len().min(self.1);
                self.1 -= n;
                self.0.push(b[..n].to_vec());
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let paste = b"\x1b[200~long paste\x1b[201~".to_vec();
        let mut w = Tight(Vec::new(), 4);
        let mut p = super::Pending::default();
        p.writes.push_back(paste.clone());
        p.writes.push_back(b"\r".to_vec());
        let mut now = std::time::Instant::now();
        while p.hold.is_none() {
            p.flush(&mut w, now);
            w.1 = 4;
        }
        assert_eq!(w.0.concat(), paste, "whole, and no Enter yet");
        p.flush(&mut w, now);
        assert_eq!(w.0.concat(), paste, "still holding");
        now += super::AFTER_BACKLOG;
        p.flush(&mut w, now);
        assert_eq!(w.0.last().unwrap(), b"\r");
    }

    use super::*;

    /// A live session on a command that just sits there. Spawns a real PTY —
    /// cheap on Linux, and the rev counter is only meaningful on a real one.
    fn idle_session(slug: &str) -> (PtySession, Receiver<SessionEvent>) {
        let (tx, rx) = mpsc::channel();
        let s = PtySession::spawn(
            slug.to_string(),
            SpawnConfig {
                command: "sleep 30".into(),
                cwd: std::env::temp_dir(),
                env: HashMap::new(),
                cols: 40,
                rows: 10,
            },
            tx,
        )
        .expect("spawn pty");
        (s, rx)
    }

    /// A find reuses its matches across scrolls and rescans only when the
    /// text or the query changes.
    #[test]
    fn a_find_rescans_only_when_text_or_query_changes() {
        let (tx, _rx) = mpsc::channel();
        let s = PtySession::spawn(
            "find-cache".to_string(),
            SpawnConfig {
                command: "printf 'alpha\\nbeta alpha\\n'; sleep 30".into(),
                cwd: std::env::temp_dir(),
                env: HashMap::new(),
                cols: 40,
                rows: 10,
            },
            tx,
        )
        .expect("spawn pty");
        let started = std::time::Instant::now();
        while s.search("alpha", false, None, false).0 < 2 {
            assert!(started.elapsed().as_secs() < 10, "no output");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Poison the cache: a hit now answers from it, not from the screen.
        s.search_cache.lock().unwrap().as_mut().unwrap().all.clear();
        assert_eq!(
            s.search("alpha", false, None, false).0,
            0,
            "scrolling reuses"
        );
        s.scroll_lines(1);
        assert_eq!(
            s.search("alpha", false, None, false).0,
            0,
            "scroll keeps it"
        );
        // A different query, or new text, rescans.
        assert_eq!(s.search("beta", false, None, false).0, 1);
        s.search("alpha", false, None, false);
        s.search_cache.lock().unwrap().as_mut().unwrap().all.clear();
        s.content_rev.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.search("alpha", false, None, false).0, 2);
    }

    /// The invariant waking a slept pane rests on: a replacement session must
    /// carry the frame count forward, because clients drop every frame that
    /// isn't newer than the last one they painted. A pane that slept at rev
    /// 5000 and woke at rev 1 stayed frozen on its pre-sleep screen.
    #[test]
    fn a_seeded_session_counts_on_from_the_frame_it_replaced() {
        let (s, _rx) = idle_session("seed");
        assert_eq!(s.rev(), 1, "a fresh session starts the count");

        s.seed_rev(5000);
        assert_eq!(s.rev(), 5001, "the next frame must beat the frozen one");

        s.bump_rev();
        assert_eq!(s.rev(), 5002);
    }

    /// A theme switch recolors the seeded slots but keeps the ones the
    /// program set for itself.
    #[test]
    fn retheme_moves_seeded_slots_and_keeps_program_colors() {
        let (s, _rx) = idle_session("retheme");
        let old = term_colors();
        {
            let mut term = s.term.lock();
            let mut seq = String::new();
            push_osc_color(&mut seq, "4;1", 0x123456);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut *term, seq.as_bytes());
        }
        let new = seance_core::schemes::find("riso").unwrap().term.unwrap();
        s.retheme(&old, &new);
        let term = s.term.lock();
        let c = term.colors();
        assert_eq!(c[1].map(pack_rgb), Some(0x123456));
        assert_eq!(c[2].map(pack_rgb), Some(new.ansi[2]));
        assert_eq!(
            c[NamedColor::Background as usize].map(pack_rgb),
            Some(new.bg)
        );
        assert_eq!(
            c[NamedColor::Foreground as usize].map(pack_rgb),
            Some(new.fg)
        );
    }

    /// Closing a pane froze the whole daemon: the session dropped under the
    /// engine lock and waited on its shell, which sat in exit waiting for tty
    /// output nobody read anymore (a job still writing, claude under zsh).
    /// Dropping must return at once, and the job must still die.
    #[test]
    fn closing_a_pane_whose_job_keeps_writing_neither_blocks_nor_leaks() {
        let (tx, _rx) = mpsc::channel();
        let s = PtySession::spawn(
            "stuck".into(),
            SpawnConfig {
                command: "sh -c 'trap \"\" HUP TERM; \
                          (trap \"\" HUP TERM; while :; do printf %01000d 0; done) & wait'"
                    .into(),
                cwd: std::env::temp_dir(),
                env: HashMap::new(),
                cols: 40,
                rows: 10,
            },
            tx,
        )
        .expect("spawn pty");
        let pgid = s.child_pid().expect("child pid") as i32;
        thread::sleep(Duration::from_millis(300));

        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            drop(s);
            let _ = done_tx.send(());
        });
        assert!(
            done_rx.recv_timeout(Duration::from_secs(1)).is_ok(),
            "dropping the session blocked on its child"
        );

        let gone = (0..100).any(|_| {
            thread::sleep(Duration::from_millis(50));
            unsafe { libc::kill(-pgid, 0) != 0 }
        });
        assert!(gone, "the pane's process group outlived the close");
    }

    /// Seeding is a floor, never an assignment — a stale floor arriving after
    /// the session has already drawn must not rewind it under a client.
    #[test]
    fn seeding_below_the_current_count_leaves_it_alone() {
        let (s, _rx) = idle_session("floor");
        s.seed_rev(100);
        s.seed_rev(7);
        assert_eq!(s.rev(), 101);
    }
}
