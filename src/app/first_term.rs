//! First launch of the standalone Mac app: a full-window candlelit terminal.
//! "What do you want to start?" (Claude, agy, Codex) opens a real daemon
//! terminal; Seance types the tool's official install line when the tool is
//! missing, starts it, and the person answers the tool's own sign-in and
//! trust screens there. When the tool reaches its prompt the terminal lifts
//! and Chat opens. Once per install (a flag in the state folder).
//!
//! Two panes sit behind the one overlay: a plain shell that gets the install
//! line, then the tool itself as the circle's lead (Seance only treats a pane
//! as an agent when the tool is the pane's own command).

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, WeakEntity, Window};
use gpui_component::StyledExt as _;
use seance_core::agent_state::{classify, Activity};
use seance_core::snapshot::GridSnapshot;

use super::views::ViewMode;
use super::SeanceApp;

const FLAG: &str = "first-run-terminal-done";
const PICK: &str = "first-run-tool";
pub(super) const SHELL: &str = "first-run-shell";
const TICK: Duration = Duration::from_millis(400);
/// Ticks (10 s) with no tool pane before it is started again.
const RESTART_AFTER: u8 = 25;
/// Ticks (1.2 s) a stopped install must look stopped before Try again shows.
const FAILED_AFTER: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Claude,
    Agy,
    Codex,
}

impl Tool {
    const ALL: [Tool; 3] = [Tool::Claude, Tool::Agy, Tool::Codex];

    fn name(self) -> &'static str {
        match self {
            Tool::Claude => "Claude",
            Tool::Agy => "agy",
            Tool::Codex => "Codex",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Tool::Claude => "Anthropic's Claude Code",
            Tool::Agy => "Google's Antigravity",
            Tool::Codex => "OpenAI's Codex",
        }
    }

    fn bin(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Agy => "agy",
            Tool::Codex => "codex",
        }
    }

    /// The tool's own install line. Sources: code.claude.com/docs/en/setup,
    /// antigravity.google/docs/getting-started, github.com/openai/codex README.
    /// Each puts its binary in ~/.local/bin.
    pub(super) fn install(self) -> &'static str {
        match self {
            Tool::Claude => "curl -fsSL https://claude.ai/install.sh | bash",
            Tool::Agy => "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            Tool::Codex => "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
        }
    }

    /// The name of the pane the tool runs in.
    fn pane_name(self) -> &'static str {
        self.bin()
    }

    fn from_bin(s: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.bin() == s.trim())
    }

    /// The command a pane runs this tool with: the installed path when it has
    /// no space in it (the agent is read from the command's first word).
    pub(super) fn command(self) -> String {
        local_bin(self)
            .map(|p| p.to_string_lossy().into_owned())
            .filter(|p| !p.contains(char::is_whitespace))
            .unwrap_or_else(|| self.bin().to_string())
    }
}

/// The tool that leads a circle Seance starts on its own. Claude unless the
/// person picked agy or Codex at first run and has not added Claude since.
pub(super) fn default_lead(picked: Option<Tool>, claude_passed: bool) -> Tool {
    match picked {
        Some(t) if t != Tool::Claude && !claude_passed => t,
        _ => Tool::Claude,
    }
}

pub(super) fn lead_tool() -> Tool {
    let picked = crate::state::state_dir()
        .ok()
        .and_then(|d| std::fs::read_to_string(d.join(PICK)).ok())
        .and_then(|s| Tool::from_bin(&s));
    default_lead(picked, crate::claude_check::already_passed())
}

fn save_pick(tool: Tool) {
    if let Ok(d) = crate::state::state_dir() {
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(PICK), tool.bin());
    }
}

/// Start `tool` as `ws`'s lead: Claude through the daemon's Claude start, the
/// others as a pane named for the tool in the home folder.
pub(super) fn start_tool(
    client: &std::sync::Arc<crate::gui_client::GuiClient>,
    tool: Tool,
    ws: &str,
) {
    if tool == Tool::Claude {
        let _ = client.start_claude(ws);
        return;
    }
    let _ = client.spawn_pane(
        tool.pane_name(),
        Some("~".into()),
        Some(tool.command()),
        Some(ws.to_string()),
        None,
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    /// The modal is up.
    Pick,
    /// A shell is open; the install line is typed, then run.
    Install,
    /// The tool is running; the person answers its screens.
    Agent,
    /// At its prompt: the overlay lifts on the next frame.
    Lift,
}

pub(super) struct FirstTerm {
    phase: Phase,
    tool: Tool,
    ws: String,
    typed: bool,
    declined: bool,
    idle: u8,
    /// Looks in a row that found no tool pane after it was started.
    gone: u8,
    /// The shell has been on screen at least once.
    shell_seen: bool,
    /// Looks in a row that found the install stopped without the tool.
    stalled: u8,
    /// The install stopped or the shell quit: the Try again button shows.
    failed: bool,
    /// The shell Try again closed: ignored until the daemon drops it, so the
    /// install line is never typed into a dying pane.
    old_shell: Option<String>,
}

/// Only the standalone Mac build, once, and never for someone who already got
/// through the welcome or the Claude check (an upgrade, or a returning user).
pub(super) fn should_show(
    standalone: bool,
    done: bool,
    welcome_seen: bool,
    claude_passed: bool,
) -> bool {
    standalone && !done && !welcome_seen && !claude_passed
}

pub(super) fn done() -> bool {
    crate::state::state_dir().is_ok_and(|d| d.join(FLAG).exists())
}

fn mark_done() {
    if let Ok(d) = crate::state::state_dir() {
        let _ = std::fs::create_dir_all(&d);
        let _ = std::fs::write(d.join(FLAG), b"1");
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Wait,
    TypeInstall,
    /// The installer asked "Start it now? [y/N]": say no, Seance starts it.
    DeclineStart,
    SpawnAgent,
    Done,
}

/// What the tick does. `shell_ready`: the shell is showing a prompt.
/// `idle`: consecutive looks that found the tool at its prompt.
pub(super) fn next(
    phase: Phase,
    typed: bool,
    installed: bool,
    shell_ready: bool,
    asks_to_start: bool,
    idle: u8,
) -> Next {
    match (phase, typed, installed, shell_ready) {
        (Phase::Install, false, _, true) => Next::TypeInstall,
        (Phase::Install, true, ..) if asks_to_start => Next::DeclineStart,
        (Phase::Install, true, true, true) => Next::SpawnAgent,
        (Phase::Agent, ..) if idle >= 2 => Next::Done,
        _ => Next::Wait,
    }
}

/// The install ended without the tool: the shell is back at its prompt after
/// the line was typed, or the shell itself is gone.
pub(super) fn install_stalled(
    typed: bool,
    installed: bool,
    shell_ready: bool,
    shell_present: bool,
    shell_seen: bool,
) -> bool {
    !installed && ((typed && shell_ready) || (shell_seen && !shell_present))
}

/// What finishing first run does with Claude: only a Claude pick counts as
/// Claude set up, and the hold on new Claude panes is released for every pick
/// (an agy or Codex person would otherwise be stuck with no Claude starts).
/// Returns (claude set up, release the hold).
pub(super) fn on_done(tool: Tool) -> (bool, bool) {
    (tool == Tool::Claude, true)
}

/// Codex's installer ends on "Start Codex now? [y/N]" and waits.
fn asks_to_start(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.contains("now?") && l.trim_end().ends_with("[y/N]"))
}

/// The last non-empty line looks like a shell prompt waiting for a command.
fn at_shell_prompt(screen: &str) -> bool {
    screen
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| {
            let mut c = l.trim_end().chars().rev();
            match c.next() {
                // bash and sh: "bash-3.2$", "~ #".
                Some('$' | '#' | '>' | '\u{276f}' | '\u{279c}') => true,
                // zsh "~ %": a progress line's "64%" is not a prompt.
                Some('%') => c.next().is_some_and(char::is_whitespace),
                _ => false,
            }
        })
}

/// The two helper lines under the terminal: what the person should do, and
/// what the creature says. Both must be true of the screen.
pub(super) fn hint(tool: Tool, phase: Phase, screen: &str, failed: bool) -> (String, String) {
    let n = tool.name();
    if failed {
        return (
            format!("The {n} install did not finish."),
            "Press Try again and Seance types it once more.".into(),
        );
    }
    if phase == Phase::Install {
        return (
            "Seance typed this for you. Nothing to do yet.".into(),
            format!("One minute. {n} only goes in your user folder."),
        );
    }
    if screen.contains("Quick safety check") {
        return (
            "Press Up or Down to move, Enter to pick.".into(),
            format!("Pick Yes so {n} can work here."),
        );
    }
    if screen.contains("Paste code here") || screen.contains("Browser didn't open") {
        return (
            "Finish in your browser, then paste the code here.".into(),
            format!("{n} signs in with your account."),
        );
    }
    (
        format!("Answer {n}'s questions here."),
        "Almost there. Seance takes over when it is ready.".into(),
    )
}

/// The tool is at its own prompt, not on one of its first-run screens. Claude's
/// text-style picker draws a cursor row the classifier reads as an idle
/// composer, so the first-run screens are named here and Claude's prompt must
/// also show its shortcuts line.
pub(super) fn reached_prompt(tool: Tool, screen: &str, title: Option<&str>) -> bool {
    const FIRST_RUN: [&str; 9] = [
        "choose the text style",
        "select login method",
        "quick safety check",
        "paste code here",
        "press enter to continue",
        "let's get started",
        "sign in with",
        "choose how you want to use",
        "do you trust",
    ];
    let lower = screen.to_lowercase();
    classify(screen, title).activity == Activity::Idle
        && !FIRST_RUN.iter().any(|m| lower.contains(m))
        && (tool != Tool::Claude || screen.contains("for shortcuts"))
}

fn screen_text(snap: &GridSnapshot) -> String {
    let cols = snap.cols as usize;
    if cols == 0 {
        return String::new();
    }
    snap.cells
        .chunks(cols)
        .map(|r| {
            r.iter()
                .map(|c| c.c)
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn local_bin(tool: Tool) -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let p = home.join(".local/bin").join(tool.bin());
    p.is_file().then_some(p)
}

/// A quick look at the usual places (no login shell: this runs on the UI thread).
fn installed(tool: Tool) -> bool {
    local_bin(tool).is_some()
        || ["/opt/homebrew/bin", "/usr/local/bin"]
            .iter()
            .any(|d| Path::new(d).join(tool.bin()).is_file())
}

/// The mock draws the terminal at about twice the normal size.
const TERM_SIZE: f32 = 20.;

impl SeanceApp {
    /// Raise the terminal if this launch is the first. True when it is up (the
    /// old Claude card and the welcome cards then stay away).
    pub(super) fn start_first_term(&mut self, cx: &mut Context<Self>) -> bool {
        let seen = crate::state::state_dir().is_ok_and(|d| super::welcome::seen_in(&d));
        if !should_show(
            crate::claude_check::starts_claude_here(),
            done(),
            seen,
            crate::claude_check::already_passed(),
        ) {
            return false;
        }
        // Nothing starts a Claude lead on its own while this runs.
        crate::claude_check::hold_new_claude(true);
        // Keys reach a pane only in Classic's focus rules; Chat on done.
        self.switch_view(ViewMode::Classic, false, cx);
        crate::term_font::set_override(Some(TERM_SIZE));
        self.first_term = Some(FirstTerm {
            phase: Phase::Pick,
            tool: Tool::Claude,
            ws: self
                .selected_workspace
                .clone()
                .unwrap_or_else(|| "main".into()),
            typed: false,
            declined: false,
            idle: 0,
            gone: 0,
            shell_seen: false,
            stalled: 0,
            failed: false,
            old_shell: None,
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| loop {
            cx.background_executor().timer(TICK).await;
            let Ok(live) = this.update(cx, |t, cx| t.first_term_tick(cx)) else {
                break;
            };
            if !live {
                break;
            }
        })
        .detach();
        true
    }

    fn pane_slug(&self, ws: &str, name: &str) -> Option<String> {
        self.panes
            .iter()
            .rev()
            .find(|p| p.workspace == ws && p.name == name)
            .map(|p| p.slug.clone())
    }

    fn shell_slug(&self, ws: &str, old: Option<&str>) -> Option<String> {
        self.panes
            .iter()
            .rev()
            .find(|p| p.workspace == ws && p.name == SHELL && Some(p.slug.as_str()) != old)
            .map(|p| p.slug.clone())
    }

    fn pane_screen(&self, slug: &str, cx: &Context<Self>) -> String {
        self.panes
            .iter()
            .find(|p| p.slug == slug)
            .and_then(|p| p.remote_terminal())
            .map(|t| screen_text(&t.read(cx).snapshot))
            .unwrap_or_default()
    }

    pub(super) fn first_term_pick(&mut self, tool: Tool, cx: &mut Context<Self>) {
        let Some(ft) = self.first_term.as_mut() else {
            return;
        };
        if ft.phase != Phase::Pick {
            return;
        }
        ft.tool = tool;
        let ws = ft.ws.clone();
        self.selected_workspace = Some(ws.clone());
        if installed(tool) {
            self.first_term.as_mut().unwrap().phase = Phase::Agent;
            self.first_term_spawn_agent(tool, &ws);
        } else {
            self.first_term.as_mut().unwrap().phase = Phase::Install;
            let _ = self
                .client
                .spawn_pane(SHELL, Some("~".into()), None, Some(ws), None);
        }
        cx.notify();
    }

    /// Try again: a fresh shell, and the install line typed once more.
    pub(super) fn first_term_retry(&mut self, cx: &mut Context<Self>) {
        let Some(ft) = self.first_term.as_mut().filter(|f| f.failed) else {
            return;
        };
        let ws = ft.ws.clone();
        ft.typed = false;
        ft.declined = false;
        ft.shell_seen = false;
        ft.stalled = 0;
        ft.failed = false;
        let old = self.shell_slug(&ws, None);
        if let Some(old) = old.as_deref() {
            let _ = self.client.kill(old);
        }
        self.first_term.as_mut().unwrap().old_shell = old;
        let _ = self
            .client
            .spawn_pane(SHELL, Some("~".into()), None, Some(ws), None);
        cx.notify();
    }

    fn first_term_spawn_agent(&self, tool: Tool, ws: &str) {
        let client = std::sync::Arc::clone(&self.client);
        let ws = ws.to_string();
        std::thread::spawn(move || start_tool(&client, tool, &ws));
    }

    /// One look. Returns false once the terminal is gone.
    fn first_term_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ft) = self.first_term.as_ref() else {
            return false;
        };
        let (phase, tool, ws, typed) = (ft.phase, ft.tool, ft.ws.clone(), ft.typed);
        if phase == Phase::Lift {
            return false;
        }
        let old_shell = ft.old_shell.clone();
        let shell = self.shell_slug(&ws, old_shell.as_deref());
        let shell_ready = shell
            .as_deref()
            .is_some_and(|s| at_shell_prompt(&self.pane_screen(s, cx)));
        let agent = self.pane_slug(&ws, tool.pane_name());
        let idle_now = agent.as_deref().is_some_and(|a| {
            let title = self
                .panes
                .iter()
                .find(|p| p.slug == a)
                .and_then(|p| p.remote_terminal())
                .and_then(|t| t.read(cx).title());
            reached_prompt(tool, &self.pane_screen(a, cx), title.as_deref())
        });
        let ft = self.first_term.as_mut().unwrap();
        ft.shell_seen |= shell.is_some();
        let stalled_now = phase == Phase::Install
            && install_stalled(
                typed,
                installed(tool),
                shell_ready,
                shell.is_some(),
                ft.shell_seen,
            );
        ft.stalled = if stalled_now { ft.stalled + 1 } else { 0 };
        ft.failed = ft.stalled >= FAILED_AFTER;
        // The tool was quit (exit, Ctrl+C) or never came up: start it again.
        ft.gone = if phase == Phase::Agent && agent.is_none() {
            ft.gone + 1
        } else {
            0
        };
        if ft.gone >= RESTART_AFTER {
            ft.gone = 0;
            self.first_term_spawn_agent(tool, &ws);
        }
        let ft = self.first_term.as_mut().unwrap();
        ft.idle = if idle_now { ft.idle + 1 } else { 0 };
        let idle = ft.idle;
        let asks = shell
            .as_deref()
            .is_some_and(|s| asks_to_start(&self.pane_screen(s, cx)));
        let ft = self.first_term.as_mut().unwrap();
        let asks = asks && !ft.declined;
        let failed = ft.failed;
        // A stopped install waits for the Try again button.
        let step = if failed {
            Next::Wait
        } else {
            next(phase, typed, installed(tool), shell_ready, asks, idle)
        };
        match step {
            Next::Wait => {}
            Next::TypeInstall => {
                if let Some(s) = shell.as_deref() {
                    let _ = self.client.inject(s, tool.install(), true);
                    self.first_term.as_mut().unwrap().typed = true;
                }
            }
            Next::DeclineStart => {
                if let Some(s) = shell.as_deref() {
                    let _ = self.client.inject(s, "n", true);
                    self.first_term.as_mut().unwrap().declined = true;
                }
            }
            Next::SpawnAgent => {
                if let Some(s) = shell.as_deref() {
                    let _ = self.client.kill(s);
                }
                self.first_term.as_mut().unwrap().phase = Phase::Agent;
                self.first_term_spawn_agent(tool, &ws);
            }
            Next::Done => {
                if let Ok(d) = crate::state::state_dir() {
                    super::welcome::mark_seen_in(&d);
                }
                mark_done();
                save_pick(tool);
                // Another tool's person has no Claude set up: the Claude card
                // comes on a later launch (the normal check). The hold ends
                // either way so the app is not stuck.
                let (claude, release) = on_done(tool);
                if claude {
                    crate::claude_check::mark_passed();
                }
                if release {
                    crate::claude_check::hold_new_claude(false);
                }
                self.first_term.as_mut().unwrap().phase = Phase::Lift;
            }
        }
        // Keys go to the pane on show.
        if let Some(s) = agent.or(shell) {
            if self.active_slug.as_deref() != Some(s.as_str()) {
                self.pending_focus = Some(s.clone());
            }
            self.active_slug = Some(s);
        }
        cx.notify();
        true
    }

    /// Called from render, which has the window: the lift opens Chat on the
    /// circle the tool is leading.
    pub(super) fn first_term_lift(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ft) = self.first_term.as_ref() else {
            return;
        };
        if ft.phase != Phase::Lift {
            return;
        }
        let ws = ft.ws.clone();
        self.first_term = None;
        crate::term_font::set_override(None);
        self.switch_view(ViewMode::Chat, true, cx);
        self.chat_select(&ws, window, cx);
    }

    pub(super) fn render_first_term(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let ft = self.first_term.as_ref()?;
        let ink = rgb(0xf0e0c8);
        let amber = rgb(0xf5a53a);
        let faint = rgb(0x9a8a74);
        let slug = match ft.phase {
            Phase::Install => self.shell_slug(&ft.ws, ft.old_shell.as_deref()),
            _ => self.pane_slug(&ft.ws, ft.tool.pane_name()),
        };
        let screen = slug
            .as_deref()
            .map(|s| self.pane_screen(s, cx))
            .unwrap_or_default();
        let pane = slug
            .and_then(|s| self.panes.iter().find(|p| p.slug == s))
            .map(|p| p.content_element());
        let (pill, bubble) = hint(ft.tool, ft.phase, &screen, ft.failed);
        let title = match ft.phase {
            Phase::Pick => "Terminal".to_string(),
            _ => format!("Terminal · starting {}", ft.tool.name()),
        };
        let header = div()
            .flex_none()
            .flex()
            .gap_3()
            .items_baseline()
            .px_8()
            .pt_5()
            .child(
                div()
                    .text_xl()
                    .font_bold()
                    .text_color(amber)
                    .child("seance"),
            )
            .child(div().text_color(faint).child(title));
        let term = div()
            .flex_1()
            .min_h_0()
            .px_16()
            .py_6()
            .overflow_hidden()
            .children(pane);
        let helpers = (ft.phase != Phase::Pick).then(|| {
            div()
                .absolute()
                .bottom_8()
                .left_16()
                .right_16()
                .flex()
                .items_end()
                .justify_between()
                .child(
                    div()
                        .px_5()
                        .py_3()
                        .text_lg()
                        .shadow(vec![glow(0.25, 24.)])
                        .rounded_full()
                        .border_1()
                        .border_color(amber)
                        .bg(rgb(0x2a1f14))
                        .text_color(amber)
                        .child(pill),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_3()
                        .child(
                            div()
                                .max_w(px(420.))
                                .px_5()
                                .py_4()
                                .text_lg()
                                .rounded_lg()
                                .border_1()
                                .border_color(rgb(0x4a3a28))
                                .bg(rgb(0x2a1f14))
                                .text_color(ink)
                                .child(bubble),
                        )
                        .child(super::sprite::render(
                            &super::sprite::for_circle(&ft.ws),
                            4.,
                            false,
                        )),
                )
        });
        let retry = ft.failed.then(|| {
            div()
                .absolute()
                .bottom_32()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .id("first-term-retry")
                        .px_8()
                        .py_3()
                        .text_xl()
                        .font_bold()
                        .rounded_full()
                        .bg(amber)
                        .text_color(rgb(0x1c1510))
                        .cursor_pointer()
                        .shadow(vec![glow(0.35, 30.)])
                        .child("Try again")
                        .on_click(cx.listener(|this, _, _, cx| this.first_term_retry(cx))),
                )
        });
        let modal = (ft.phase == Phase::Pick).then(|| {
            let card = |tool: Tool| {
                div()
                    .id(("first-term-pick", tool as usize))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .py_8()
                    .rounded_xl()
                    .border_1()
                    .border_color(if tool == ft.tool { amber } else { rgb(0x4a3a28) })
                    .bg(rgb(0x2a1f14))
                    .cursor_pointer()
                    .hover(|s| s.border_color(amber))
                    .child(div().h(px(30.)).children((tool == Tool::Agy).then(|| super::sprite::render_agy_arch(3.))))
                    .child(div().text_xl().font_bold().text_color(ink).child(tool.name()))
                    .child(div().text_sm().text_color(faint).child(tool.blurb()))
                    .on_click(cx.listener(move |this, _, _, cx| this.first_term_pick(tool, cx)))
            };
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.55))
                .occlude()
                .child(
                    div()
                        .w(px(760.))
                        .flex()
                        .flex_col()
                        .gap_5()
                        .p_10()
                        .shadow(vec![glow(0.22, 60.)])
                        .rounded_2xl()
                        .border_1()
                        .border_color(amber)
                        .bg(rgb(0x1c1510))
                        .child(
                            div()
                                .text_3xl()
                                .font_bold()
                                .text_color(amber)
                                .child("What do you want to start?"),
                        )
                        .child(div().text_lg().text_color(faint).child(
                            "Pick one. Seance opens it for you in the terminal behind this and gets it ready.",
                        ))
                        .child(div().flex().gap_3().children(Tool::ALL.map(card))),
                )
        });
        Some(
            div()
                .id("first-term")
                .relative()
                .size_full()
                .flex_1()
                .flex()
                .flex_col()
                .bg(rgb(0x0d0a08))
                .rounded(px(22.))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(0x3a2a18))
                .child(candle_glow())
                .child(header)
                .child(term)
                .children(helpers)
                .children(retry)
                .children(modal)
                .into_any_element(),
        )
    }
}

fn glow(alpha: f32, blur: f32) -> gpui::BoxShadow {
    gpui::BoxShadow {
        color: gpui::hsla(0.09, 0.88, 0.58, alpha),
        offset: gpui::point(px(0.), px(0.)),
        blur_radius: px(blur),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The mock's candlelight: a warm pool at the bottom edge over a dark brown ground.
fn candle_glow() -> impl IntoElement {
    use gpui::{linear_color_stop, linear_gradient};
    let warm = |a: f32| gpui::hsla(0.09, 0.88, 0.58, a);
    div()
        .absolute()
        .inset_0()
        .bg(linear_gradient(
            180.,
            linear_color_stop(gpui::hsla(0.07, 0.35, 0.09, 1.0), 0.0),
            linear_color_stop(gpui::hsla(0.07, 0.3, 0.05, 1.0), 1.0),
        ))
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(300.))
                .bg(linear_gradient(
                    180.,
                    linear_color_stop(warm(0.0), 0.0),
                    linear_color_stop(warm(0.2), 1.0),
                )),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_circles_use_the_picked_tool_until_claude_is_added() {
        assert_eq!(default_lead(None, false), Tool::Claude);
        assert_eq!(default_lead(Some(Tool::Claude), false), Tool::Claude);
        assert_eq!(default_lead(Some(Tool::Codex), false), Tool::Codex);
        assert_eq!(default_lead(Some(Tool::Agy), false), Tool::Agy);
        assert_eq!(default_lead(Some(Tool::Codex), true), Tool::Claude);
        assert_eq!(Tool::from_bin("codex\n"), Some(Tool::Codex));
        assert_eq!(Tool::from_bin("nope"), None);
    }

    #[test]
    fn only_a_new_standalone_install_sees_it() {
        assert!(should_show(true, false, false, false));
        // Brian's own build, a thin client, or any marker of an earlier run.
        assert!(!should_show(false, false, false, false));
        assert!(!should_show(true, true, false, false));
        assert!(!should_show(true, false, true, false));
        assert!(!should_show(true, false, false, true));
    }

    #[test]
    fn the_install_is_typed_once_at_a_prompt_and_the_tool_starts_after_it() {
        use Phase::*;
        assert_eq!(next(Install, false, false, false, false, 0), Next::Wait);
        assert_eq!(
            next(Install, false, false, true, false, 0),
            Next::TypeInstall
        );
        // Typed, still installing: wait, even with a prompt not back yet.
        assert_eq!(next(Install, true, false, false, false, 0), Next::Wait);
        assert_eq!(next(Install, true, true, false, false, 0), Next::Wait);
        assert_eq!(next(Install, true, true, true, false, 0), Next::SpawnAgent);
        // Codex's installer stops to ask; the answer is no, once.
        assert_eq!(
            next(Install, true, true, false, true, 0),
            Next::DeclineStart
        );
        assert!(asks_to_start(
            "Codex CLI 0.175.0 installed successfully.\nStart Codex now? [y/N] "
        ));
        assert!(!asks_to_start("bash-3.2$ "));
        // Never a second type, never a start from the picker.
        assert_eq!(next(Install, true, false, true, false, 0), Next::Wait);
        assert_eq!(next(Pick, false, true, true, false, 9), Next::Wait);
    }

    #[test]
    fn it_lifts_only_after_two_looks_at_the_prompt() {
        use Phase::*;
        assert_eq!(next(Agent, true, true, false, false, 1), Next::Wait);
        assert_eq!(next(Agent, true, true, false, false, 2), Next::Done);
        assert_eq!(next(Lift, true, true, false, false, 5), Next::Wait);
    }

    #[test]
    fn claudes_first_run_screens_are_not_its_prompt() {
        // The real text-style picker, captured from Claude Code 2.1.341: the
        // classifier alone calls it idle.
        let picker = " Let's get started.\n\n Choose the text style that looks best with your terminal\n To change this later, run /theme\n\n ❯ ✔ Auto (match terminal)\n     Dark mode\n";
        assert!(!reached_prompt(Tool::Claude, picker, None));
        assert!(!reached_prompt(
            Tool::Claude,
            "Quick safety check: is this a project you trust?",
            None
        ));
    }

    #[test]
    fn a_shell_prompt_is_the_last_line_ending_in_a_prompt_mark() {
        assert!(at_shell_prompt("Done\n\nyou@mac ~ %  \n\n"));
        assert!(at_shell_prompt("bash-3.2$ "));
        assert!(at_shell_prompt("~/code \u{276f} "));
        assert!(!at_shell_prompt("Downloading 64%\n"));
        assert!(!at_shell_prompt(""));
    }

    #[test]
    fn the_trust_line_is_true_of_the_trust_screen_only() {
        let (_, bubble) = hint(
            Tool::Claude,
            Phase::Agent,
            "Quick safety check: is this a project you trust?",
            false,
        );
        assert_eq!(bubble, "Pick Yes so Claude can work here.");
        let (_, other) = hint(Tool::Claude, Phase::Agent, "Select login method", false);
        assert!(!other.contains("Pick Yes"));
        let (pill, _) = hint(Tool::Codex, Phase::Install, "", false);
        assert!(pill.starts_with("Seance typed this"));
        let (pill, bubble) = hint(Tool::Codex, Phase::Install, "", true);
        assert!(pill.contains("did not finish") && bubble.contains("Try again"));
    }

    #[test]
    fn a_stopped_install_or_a_quit_shell_shows_try_again() {
        // (typed, installed, shell_ready, shell_present, shell_seen)
        // Typed, back at the prompt, no tool: the install failed.
        assert!(install_stalled(true, false, true, true, true));
        // Still installing (no prompt back), or it worked.
        assert!(!install_stalled(true, false, false, true, true));
        assert!(!install_stalled(true, true, true, true, true));
        // The shell quit after it was seen; before it was seen it is only slow.
        assert!(install_stalled(false, false, false, false, true));
        assert!(!install_stalled(false, false, false, false, false));
        // Not typed yet, shell at its prompt: the type step is next, not a failure.
        assert!(!install_stalled(false, false, true, true, true));
    }

    #[test]
    fn only_a_claude_pick_counts_as_claude_but_every_pick_ends_the_hold() {
        assert_eq!(on_done(Tool::Claude), (true, true));
        assert_eq!(on_done(Tool::Agy), (false, true));
        assert_eq!(on_done(Tool::Codex), (false, true));
    }
}
