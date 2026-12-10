mod afk;
mod agency;
mod agents;
mod app;
mod caps;
mod carve;
mod chain;
mod chat_api;
mod chat_local;
mod claude_check;
mod claude_signin;
mod clipboard;
mod cmdlog;
mod control;
mod ctl;
mod daemon;
mod desktop_notify;
mod events;
mod fileview;
mod gui_client;
mod host;
mod invoke;
mod kit;
mod latency_probe;
mod launch;
mod lead_sound;
mod linkguard;
mod looks;
#[cfg(target_os = "macos")]
mod mac_notify;
mod mark;
mod mdfold;
mod mdtask;
mod pane;
mod picker;
mod popout;
mod prompts;
mod remote_cache;
mod remote_term;
mod remote_term_view;
mod replayexport;
mod runtime;
mod scratchpad;
mod seance_custom;
mod selfupdate;
mod skin;
mod state;
mod subscriptions_pref;
mod suggest;
mod sysopen;
mod term_config;
mod term_font;
mod term_shared;
mod theme;
mod torch;
mod tube;
mod tunnel;
mod ui_font;
mod update;
mod webbridge;

use gpui::*;
use gpui_component::Root;

use crate::app::SeanceApp;

fn main() {
    // Rust ignores SIGPIPE by default, turning `seance ctl … | head` into a
    // broken-pipe panic. Restore the conventional CLI disposition: die quietly.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let args: Vec<String> = std::env::args().collect();

    if wants_top_help(&args) {
        print_top_help();
        return;
    }

    // `seance --version` / `-V` / `version` — never open the GUI.
    if matches!(
        args.get(1).map(String::as_str),
        Some("--version") | Some("-V") | Some("version")
    ) {
        println!("seance {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    // `seance ctl ...` — control-plane CLI client, no GUI.
    if args.get(1).map(String::as_str) == Some("ctl") {
        std::process::exit(ctl::run_ctl(args[2..].to_vec()));
    }

    // Hidden helpers used by the thin-client tunnel over ssh.
    // `seance _sockpath` — print the local daemon bind path.
    if args.get(1).map(String::as_str) == Some("_sockpath") {
        println!("{}", control::bind_socket_path().display());
        return;
    }
    // `seance _ensure-daemon` — start the local daemon if absent, wait ready.
    if args.get(1).map(String::as_str) == Some("_ensure-daemon") {
        match daemon::ensure_daemon() {
            Ok(spawned) => {
                eprintln!(
                    "[seance] daemon {}",
                    if spawned {
                        "started"
                    } else {
                        "already running"
                    }
                );
                return;
            }
            Err(e) => {
                eprintln!("[seance] ensure-daemon failed: {e:#}");
                std::process::exit(1);
            }
        }
    }

    // `seance _self-update [--feed URL]` — headless twin of the "Update ready"
    // bar's button: ask the feed, and when it names a newer build download it,
    // check it, and swap it into the app this binary lives in. No relaunch. For
    // dry runs against a scratch copy; exits 3 when there is nothing newer.
    if args.get(1).map(String::as_str) == Some("_self-update") {
        let feed = args
            .iter()
            .position(|a| a == "--feed")
            .and_then(|i| args.get(i + 1).cloned())
            .unwrap_or_else(selfupdate::feed_url);
        let current = env!("CARGO_PKG_VERSION");
        match selfupdate::check(current, &feed) {
            Ok(None) => {
                eprintln!("[seance] {current} is the newest the feed knows");
                std::process::exit(3);
            }
            Ok(Some(found)) => {
                let Some(app) = selfupdate::app_path() else {
                    eprintln!("[seance] not running from an app, nothing to replace");
                    std::process::exit(1);
                };
                match selfupdate::apply(&found, &app) {
                    Ok(()) => {
                        selfupdate::grant_consent();
                        eprintln!(
                            "[seance] updated {current} -> {} at {}",
                            found.version,
                            app.display()
                        );
                        return;
                    }
                    Err(e) => {
                        eprintln!("[seance] update failed: {e:#}");
                        std::process::exit(1);
                    }
                }
            }
            Err(e) => {
                eprintln!("[seance] could not read the update feed: {e:#}");
                std::process::exit(1);
            }
        }
    }

    // `seance _restart-sessions` — headless twin of the app's "Seance was
    // updated" prompt: no dialog, same sleep / stop / start / wake. For dry
    // runs against an isolated daemon; exits 3 when the daemon isn't stale.
    if args.get(1).map(String::as_str) == Some("_restart-sessions") {
        let refusal = match gui_client::preflight(&control::bind_socket_path()) {
            Ok(()) => String::new(),
            Err(e) => format!("{e:#}"),
        };
        match update::stale_local_daemon(cfg!(target_os = "macos"), false, &refusal) {
            Some(old) => match update::restart_sessions(&old) {
                Ok(n) => {
                    eprintln!(
                        "[seance] restarted daemon from {old}, {n} circle(s) slept and woken"
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("[seance] restart failed: {e:#}");
                    std::process::exit(1);
                }
            },
            None => {
                eprintln!("[seance] local daemon is not an older build, nothing to do");
                std::process::exit(3);
            }
        }
    }

    // `seance replay` — export / list / edit session recordings.
    if args.get(1).map(String::as_str) == Some("replay") {
        match replayexport::run_cli(&args[2..]) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("[seance replay] {e:#}");
                std::process::exit(1);
            }
        }
    }

    // `seance feature-request --title T --body B` — prefilled issue page.
    if args.get(1).map(String::as_str) == Some("feature-request") {
        std::process::exit(seance_custom::run_feature_request(&args[2..]));
    }

    // `seance web` — websocket bridge + static server for the web client.
    if args.get(1).map(String::as_str) == Some("web") {
        match webbridge::run(&args[2..]) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("[seance web] {e:#}");
                std::process::exit(1);
            }
        }
    }

    // `seance daemon` — long-lived session runtime (no GUI).
    if args.get(1).map(String::as_str) == Some("daemon") {
        daemon::run_daemon(args[2..].to_vec());
    }

    // `seance upgrade` / `seance reload` / `seance daemon-upgrade` —
    // graceful daemon binary swap. Sessions survive. Prefer this over any
    // kill of the daemon process.
    if matches!(
        args.get(1).map(String::as_str),
        Some("upgrade") | Some("reload") | Some("daemon-upgrade")
    ) {
        // From an app on a Mac: the running daemon restarts from its own
        // plain copy, so refresh that and the Seance Helper it moves into.
        #[cfg(target_os = "macos")]
        if let Ok(exe) = std::env::current_exe() {
            if daemon::local_copy::in_bundle(&exe) {
                if args.iter().any(|a| a == "--dry-run") {
                    for line in daemon::local_copy::upgrade_plan(&exe) {
                        println!("{line}");
                    }
                    std::process::exit(0);
                }
                if let Err(e) = daemon::local_copy::prepare_upgrade(&exe) {
                    eprintln!("[seance] could not refresh the daemon copies: {e:#}");
                }
            }
        }
        match daemon::ensure_daemon() {
            Ok(_) => {}
            Err(e) => {
                eprintln!("[seance] {e:#}");
                std::process::exit(1);
            }
        }
        match daemon::request_upgrade() {
            Ok(()) => {
                eprintln!("[seance] daemon upgraded — sessions preserved");
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("[seance] upgrade failed: {e:#}");
                eprintln!(
                    "[seance] do NOT fall back to killing the daemon — that destroys sessions"
                );
                std::process::exit(1);
            }
        }
    }

    // `seance restart-gui` — kill only the GUI process(es), leave daemon up.
    if args.get(1).map(String::as_str) == Some("restart-gui") {
        let self_pid = std::process::id();
        let mut killed = 0u32;
        let mut dying: Vec<u32> = Vec::new();
        if let Ok(out) = std::process::Command::new("pgrep")
            .args(["-x", "seance"])
            .output()
        {
            for pid_s in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                let Ok(pid) = pid_s.parse::<u32>() else {
                    continue;
                };
                if pid == self_pid {
                    continue;
                }
                if !sysopen::is_gui_cmdline(&sysopen::process_cmdline(pid)) {
                    continue;
                }
                let _ = std::process::Command::new("kill").arg(pid_s).status();
                dying.push(pid);
                killed += 1;
            }
        }
        // WAIT for them to actually go. `kill` returns when kill(1) exits, not
        // when the target does, and a GUI takes a moment to tear down its GPU
        // context. Relaunching into that window meant the new process saw the
        // old one in pgrep and came up as a BLANK second window — which used to
        // silently discard every pin you placed in it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            dying.retain(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists());
            if dying.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        for pid in &dying {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status();
        }
        if !dying.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        eprintln!("[seance] stopped {killed} gui process(es); daemon left running");
        // Detached (own session, no inherited stdio): callers are usually an
        // agent's shell, and a GUI parented to it died with that shell's
        // process group — or kept the caller's command from ever returning.
        let bin = std::env::current_exe().expect("current_exe");
        let mut cmd = std::process::Command::new(bin);
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        match cmd.spawn() {
            Ok(child) => {
                eprintln!("[seance] gui relaunched (pid {})", child.id());
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("[seance] gui relaunch failed: {e}");
                std::process::exit(1);
            }
        }
    }

    // Durable GUI stderr + panic backtraces before anything else on this path
    // (desktop launches otherwise discard stderr). See `install_gui_stderr_log`.
    install_gui_stderr_log();

    // Resolve where the daemon lives. CLI overrides rewrite the saved
    // preference; otherwise the preference (or a reachable local daemon)
    // decides silently, and only genuine ambiguity opens the picker.
    let cli_pref = match args.get(1).map(String::as_str) {
        Some("--remote") => match args.get(2) {
            Some(host) => Some(launch::LaunchPref {
                mode: launch::LaunchMode::Remote,
                host: Some(host.clone()),
            }),
            None => {
                eprintln!("usage: seance --remote <host>");
                std::process::exit(2);
            }
        },
        Some("--local") => Some(launch::LaunchPref {
            mode: launch::LaunchMode::Local,
            host: launch::load().and_then(|p| p.host),
        }),
        _ => None,
    };
    if let Some(ref pref) = cli_pref {
        launch::save(pref);
    }
    let pref = cli_pref.or_else(launch::load);

    let boot = match &pref {
        Some(p) if p.mode == launch::LaunchMode::Remote => {
            let host = p.host.clone().unwrap_or_default();
            if host.is_empty() {
                Boot::Picker(
                    pref.clone(),
                    Some("saved remote preference has no host".into()),
                )
            } else {
                eprintln!("[seance] launch preference: remote → {host}");
                match tunnel::Tunnel::establish(&host) {
                    // A forwarded socket that accepts TCP still isn't a daemon
                    // that will talk to *this build* — ask before opening a
                    // window that can only sit there empty.
                    Ok(t) => match gui_client::preflight(&t.local_sock) {
                        Ok(()) => Boot::Remote(t),
                        Err(e) => Boot::Picker(pref.clone(), Some(format!("{host}: {e:#}"))),
                    },
                    Err(e) => Boot::Picker(pref.clone(), Some(format!("{host}: {e:#}"))),
                }
            }
        }
        Some(_) => boot_local(pref.clone()),
        // macOS: no preference means the app runs its own daemon, no picker.
        None if cfg!(target_os = "macos") => boot_local(None),
        None => {
            // No preference: a running local daemon means business as usual;
            // otherwise ask rather than silently spawning one.
            if std::os::unix::net::UnixStream::connect(control::bind_socket_path()).is_ok() {
                boot_local(None)
            } else {
                Boot::Picker(None, None)
            }
        }
    };

    // Install the shell-integration rc so default shell panes get command
    // tracking (see docs/SHELL-INTEGRATION.md).
    let rc_path = pane::shell_rc_path();
    if let Some(dir) = rc_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&rc_path, include_str!("../assets/seance.bash"));

    gpui_platform::application().run(move |cx| {
        gpui_component::init(cx);
        term_font::init(cx);
        // gpui-component's Root context binds plain tab/shift-tab to widget
        // focus traversal, which steals Tab from every terminal pane (no shell
        // tab completion). Unbind them — Tab belongs to the PTY here.
        cx.bind_keys([
            gpui::KeyBinding::new("tab", gpui::NoAction {}, Some("Root")),
            gpui::KeyBinding::new("shift-tab", gpui::NoAction {}, Some("Root")),
        ]);
        ui_font::register(cx);
        theme::init(cx);

        // Kill the ssh forward on quit — the tunnel lives and dies with the GUI.
        cx.on_app_quit(|_cx| async {
            if let Some(t) = ACTIVE_TUNNEL.get() {
                t.shutdown();
            }
        })
        .detach();

        install_app_menu(cx);

        match boot {
            Boot::Local => open_main_window(pointer_display(), cx),
            Boot::Remote(t) => {
                adopt_tunnel(t);
                open_main_window(pointer_display(), cx);
            }
            Boot::Picker(prefill, error) => open_picker_window(prefill, error, cx),
        }
        cx.activate(true);
    });
}

enum Boot {
    /// Local daemon confirmed up.
    Local,
    /// Tunnel established; connect through it.
    Remote(tunnel::Tunnel),
    /// Ask the human (prefill + optional error from a failed silent path).
    Picker(Option<launch::LaunchPref>, Option<String>),
}

/// Start (or reach) this machine's own daemon and confirm it will talk to
/// this build. When it is an older build (the app was just replaced by
/// dragging in a new one) on macOS, offer to restart sessions onto this
/// build, and only restart on a click.
fn boot_local(pref: Option<launch::LaunchPref>) -> Boot {
    match daemon::ensure_local_daemon() {
        Ok(spawned) => eprintln!(
            "[seance] {} session daemon",
            if spawned { "started" } else { "connected to" }
        ),
        Err(e) => return Boot::Picker(pref, Some(format!("local daemon: {e:#}"))),
    }
    let sock = control::bind_socket_path();
    let mut checked = gui_client::preflight(&sock);
    if let Err(e) = &checked {
        eprintln!("[seance] daemon preflight: {e:#}");
        if let Some(old) =
            update::stale_local_daemon(cfg!(target_os = "macos"), false, &format!("{e:#}"))
        {
            let go = update::confirm_restart();
            eprintln!("[seance] daemon is {old}, this is newer; restart sessions: {go}");
            if go {
                checked = update::restart_sessions(&old).and_then(|_| gui_client::preflight(&sock));
            }
        }
    }
    match checked {
        Ok(()) => Boot::Local,
        Err(e) => Boot::Picker(pref, Some(format!("local daemon: {e:#}"))),
    }
}

/// The application menu, and the handlers for the actions it dispatches.
///
/// Only macOS grows a menu bar from this; gpui's linux backend just stores
/// the menus and never renders them, so the call is harmless there and isn't
/// `cfg`-gated. It exists because a bundled `.app` is a trap without it: no
/// terminal to ctrl-C, and closing the window doesn't quit on macOS, so ⌘Q
/// hitting an app with no Quit item leaves force-quit as the only way out.
///
/// Restart and Quit. Hide / Hide Others / Show All are *zed's* actions,
/// not gpui's: each would need a real implementation here, and a menu item
/// that looks standard but does nothing is worse than no item. ⌘Q is the one
/// that was actually missing.
fn install_app_menu(cx: &mut gpui::App) {
    cx.on_action(|_: &app::actions::ActQuit, cx| cx.quit());
    // Global (no key context), so it also works while a terminal has focus,
    // and the menu item shows the chord.
    #[cfg(target_os = "macos")]
    cx.bind_keys([gpui::KeyBinding::new("cmd-q", app::actions::ActQuit, None)]);
    // gpui's restart: waits for this process to exit, then `open`s the bundle.
    cx.on_action(|_: &app::actions::ActRestart, cx| cx.restart());
    cx.on_action(|_: &app::actions::ActSuggestChange, _| suggest::open());
    cx.on_action(|_: &app::actions::ActKitSetup, cx| {
        app::kit_ui::request(app::kit_ui::KitView::Checklist);
        cx.refresh_windows();
    });
    cx.on_action(|_: &app::actions::ActKitHub, cx| {
        app::kit_ui::request(app::kit_ui::KitView::Hub);
        cx.refresh_windows();
    });
    cx.on_action(|act: &app::actions::ActUiFont, cx| pick_ui_font(&act.0, cx));
    cx.on_action(|act: &app::actions::ActLeadSound, cx| pick_lead_sound_tag(&act.0, cx));
    // "Custom…": the Seance Custom helper. The handler has no app handle, so
    // it raises a flag and the next render opens the circle (or falls back to
    // the file picker when the circle is gone).
    cx.on_action(|_: &app::actions::ActLeadSoundCustom, cx| {
        seance_custom::request_open();
        cx.refresh_windows();
    });
    cx.on_action(|_: &app::actions::ActLeadSoundFile, cx| pick_custom_file(cx));
    #[cfg(target_os = "macos")]
    mac_notify::init();
    set_app_menu(cx);
}

/// The file picker behind "Custom file…".
pub(crate) fn pick_custom_file(cx: &mut gpui::App) {
    let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picked.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        if !lead_sound::is_sound_file(&path) {
            return;
        }
        let _ = cx.update(|cx| pick_lead_sound(lead_sound::Choice::Custom(path), cx));
    })
    .detach();
}

/// Menu tags of the Lead Reply Sound rows, in `lead_sound::ROWS` order. The
/// two Custom rows have no tag.
pub(crate) const SOUND_TAGS: [&str; 7] = ["thump", "gloop", "glass", "pop", "", "", "none"];

/// A Lead Reply Sound pick by tag, from the menu or the Make it yours hub.
pub(crate) fn pick_lead_sound_tag(tag: &str, cx: &mut gpui::App) {
    let choice = match tag {
        "thump" => lead_sound::Choice::Thump,
        "gloop" => lead_sound::Choice::Gloop,
        "glass" => lead_sound::Choice::Glass,
        "pop" => lead_sound::Choice::Pop,
        "none" => lead_sound::Choice::None,
        _ => return,
    };
    pick_lead_sound(choice, cx);
}

/// A Font pick, from the menu or the hub: save it, apply it, redraw.
pub(crate) fn pick_ui_font(id: &str, cx: &mut gpui::App) {
    ui_font::save(id);
    theme::init(cx);
    set_app_menu(cx);
    cx.refresh_windows();
}

/// A menu pick: save it, tick it, and play it once so you hear what you chose.
/// Takes effect at once, the next lead finish reads the file again.
fn pick_lead_sound(choice: lead_sound::Choice, cx: &mut gpui::App) {
    lead_sound::save(&choice);
    set_app_menu(cx);
    if let Some(file) = lead_sound::for_choice(&choice) {
        desktop_notify::preview_sound(file);
    }
}

pub(crate) fn set_app_menu(cx: &mut gpui::App) {
    use gpui::{Menu, MenuItem};
    let saved = lead_sound::load();
    let tags = SOUND_TAGS;
    let rows = lead_sound::ROWS.iter().enumerate().map(|(i, (label, _))| {
        let ticked = lead_sound::ticked(saved.as_ref(), i);
        if i == 4 {
            MenuItem::action(*label, app::actions::ActLeadSoundCustom).checked(ticked)
        } else if i == 5 {
            MenuItem::action(*label, app::actions::ActLeadSoundFile).checked(ticked)
        } else {
            MenuItem::action(*label, app::actions::ActLeadSound(tags[i].into())).checked(ticked)
        }
    });
    let font_saved = ui_font::load();
    let font_rows = ui_font::FONTS.iter().map(|f| {
        MenuItem::action(f.label, app::actions::ActUiFont(f.id.into()))
            .checked(ui_font::ticked(font_saved, f.id))
    });
    // Grouped with separators: ask for things, set the app up, then leave.
    let mut seance_items = vec![
        MenuItem::action("Suggest a Change…", app::actions::ActSuggestChange),
        MenuItem::separator(),
        MenuItem::action("Check for Updates…", app::actions::ActCheckUpdates),
        MenuItem::separator(),
        MenuItem::action("Use Seance on Your Phone…", app::actions::ActPhoneGuide),
        MenuItem::action("Set up your Claude…", app::actions::ActKitSetup),
        MenuItem::action("Make it yours…", app::actions::ActKitHub),
        MenuItem::separator(),
        MenuItem::submenu(Menu::new("Font").items(font_rows)),
        MenuItem::submenu(Menu::new("Lead Reply Sound").items(rows)),
    ];
    // AFK is the standalone app's; the personal build has its own.
    if claude_check::starts_claude_here() {
        seance_items.push(
            MenuItem::action("AFK", app::actions::ActAfkToggle)
                .checked(app::AFK_ON.load(std::sync::atomic::Ordering::Relaxed)),
        );
    }
    seance_items.push(MenuItem::separator());
    seance_items.push(MenuItem::action("Restart Seance", app::actions::ActRestart));
    seance_items.push(MenuItem::action("Quit Seance", app::actions::ActQuit));
    cx.set_menus([
        Menu::new("Seance").items(seance_items),
        Menu::new("Help").items([MenuItem::action(
            "Show Welcome Again",
            app::actions::ActShowWelcome,
        )]),
    ]);
}

/// The live ssh tunnel for this GUI process, if any. Static so the quit hook
/// and any diagnostics can reach it; set exactly once per process.
static ACTIVE_TUNNEL: std::sync::OnceLock<tunnel::Tunnel> = std::sync::OnceLock::new();

/// Port preview: a localhost link from a daemon on another machine needs that
/// port forwarded here first. No tunnel (local daemon): nothing to do.
pub fn forward_port_from_host(port: u16) -> Result<(), String> {
    match ACTIVE_TUNNEL.get() {
        Some(t) => t.forward_port(port).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// The host's dev server stopped: drop its forward here.
pub fn close_port_from_host(port: u16) {
    if let Some(t) = ACTIVE_TUNNEL.get() {
        t.close_port(port);
    }
}

/// The machine the daemon (and so every pane) runs on: the tunnel's host,
/// else this one ("XPS", "Mac").
pub fn daemon_machine() -> String {
    match ACTIVE_TUNNEL.get() {
        Some(t) => {
            let host = t.host.rsplit('@').next().unwrap_or(&t.host);
            seance_core::ports::machine_label("", host)
        }
        None => crate::sysopen::this_machine(),
    }
}

/// Point every in-process client (gui socket, shelled `seance ctl`) at the
/// forwarded socket, then stash the tunnel for the process lifetime.
fn adopt_tunnel(t: tunnel::Tunnel) {
    eprintln!(
        "[seance] remote daemon via {} ({})",
        t.host,
        t.local_sock.display()
    );
    // SAFETY: called on the main thread before the GUI connects or spawns.
    unsafe {
        std::env::set_var("SEANCE_SOCKET", &t.local_sock);
    }
    let _ = ACTIVE_TUNNEL.set(t);
}

/// The display under the mouse pointer, which is where you just opened
/// Seance from (Spotlight, the Dock). Without it a new window always lands on
/// the display with the menu bar, and so in that display's Space. None off
/// macOS, or when CoreGraphics can't say.
pub(crate) fn pointer_display() -> Option<gpui::DisplayId> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::c_void;
        #[repr(C)]
        struct CGPoint {
            x: f64,
            y: f64,
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        extern "C" {
            fn CGEventCreate(source: *const c_void) -> *mut c_void;
            fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
            fn CGGetDisplaysWithPoint(
                point: CGPoint,
                max: u32,
                displays: *mut u32,
                count: *mut u32,
            ) -> i32;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        extern "C" {
            fn CFRelease(cf: *const c_void);
        }
        // SAFETY: a null-source CGEvent only reports where the pointer is;
        // it is released before the lookup. Both use global display points.
        unsafe {
            let event = CGEventCreate(std::ptr::null());
            if event.is_null() {
                return None;
            }
            let at = CGEventGetLocation(event);
            CFRelease(event);
            let (mut id, mut count) = (0u32, 0u32);
            if CGGetDisplaysWithPoint(at, 1, &mut id, &mut count) != 0 || count == 0 {
                return None;
            }
            Some(gpui::DisplayId::new(id as u64))
        }
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// `display` is where to open: the pointer's at launch, the connect
/// picker's after it.
fn open_main_window(display: Option<gpui::DisplayId>, cx: &mut App) {
    let bounds = Bounds::centered(display, size(px(1480.), px(920.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: display,
            titlebar: Some(TitlebarOptions {
                title: Some("seance".into()),
                ..Default::default()
            }),
            app_id: Some("seance".into()),
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(|cx| SeanceApp::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    )
    .expect("failed to open window");
}

fn open_picker_window(prefill: Option<launch::LaunchPref>, error: Option<String>, cx: &mut App) {
    let display = pointer_display();
    let bounds = Bounds::centered(display, size(px(680.), px(360.)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: display,
            titlebar: Some(TitlebarOptions {
                title: Some("seance — connect".into()),
                ..Default::default()
            }),
            app_id: Some("seance".into()),
            ..Default::default()
        },
        |_window, cx| {
            cx.new(|cx| {
                picker::LaunchPicker::new(
                    prefill,
                    error,
                    cx,
                    Box::new(|outcome, window, cx| {
                        if let picker::PickOutcome::Remote(t) = outcome {
                            adopt_tunnel(t);
                        }
                        // Where the picker is, though the pointer may have
                        // moved on while it connected.
                        open_main_window(window.display(cx).map(|d| d.id()), cx);
                        window.remove_window();
                    }),
                )
            })
        },
    )
    .expect("failed to open picker window");
}

/// Redirect GUI process stderr to a durable append log so panics / GPUI noise
/// survive desktop launches (`Terminal=false` otherwise swallows them).
///
/// Path: `$SEANCE_STATE_DIR/gui.stderr.log` (default `~/.local/share/seance/`).
/// Rotates to `gui.stderr.log.1` above ~5 MiB. Sets `RUST_BACKTRACE=1` when
/// unset so panics include stacks. No-op for `ctl` / `daemon` (those paths
/// never call this). Best-effort — failures never block launch.
fn install_gui_stderr_log() {
    // Prefer full backtraces on panic for post-mortem (user can override).
    if std::env::var_os("RUST_BACKTRACE").is_none() {
        // SAFETY: single-threaded at main startup; no other threads yet.
        unsafe {
            std::env::set_var("RUST_BACKTRACE", "1");
        }
    }

    let dir = match gui_log_dir() {
        Some(d) => d,
        None => return,
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("gui.stderr.log");
    rotate_gui_log_if_large(&path);

    let file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(_) => return,
    };

    use std::io::Write;
    let mut file = file;
    let ts = chrono_lite_stamp();
    let banner = format!(
        "\n--- seance gui pid={} version={} started={} ---\n",
        std::process::id(),
        env!("CARGO_PKG_VERSION"),
        ts
    );
    let _ = file.write_all(banner.as_bytes());
    let _ = file.flush();

    // If the user launched from a real terminal, leave a breadcrumb on the TTY
    // before we steal fd 2.
    let stderr_is_tty = unsafe { libc::isatty(libc::STDERR_FILENO) == 1 };
    if stderr_is_tty {
        let _ = writeln!(
            std::io::stderr(),
            "[seance] gui stderr → {}",
            path.display()
        );
    }

    // Point fd 2 at the log file so `eprintln!`, panic hooks, and C libraries
    // all land in the durable path.
    let fd = {
        use std::os::fd::AsRawFd;
        file.as_raw_fd()
    };
    unsafe {
        if libc::dup2(fd, libc::STDERR_FILENO) < 0 {
            return;
        }
    }
    // Keep `file` open for the process lifetime via leak — the fd is what
    // matters after dup2; dropping would close our only handle if dup failed
    // mid-way. Leak is intentional.
    std::mem::forget(file);

    eprintln!("[seance] gui log ready (RUST_BACKTRACE=1)");
}

fn gui_log_dir() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("SEANCE_STATE_DIR") {
        if !dir.is_empty() {
            let expanded = shellexpand::full(&dir).ok()?;
            return Some(std::path::PathBuf::from(expanded.as_ref()));
        }
    }
    Some(std::path::PathBuf::from(
        shellexpand::tilde("~/.local/share/seance").as_ref(),
    ))
}

fn rotate_gui_log_if_large(path: &std::path::Path) {
    const MAX: u64 = 5 * 1024 * 1024; // 5 MiB
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() < MAX {
        return;
    }
    let bak = path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("gui.stderr.log.1");
    let _ = std::fs::rename(path, bak);
}

fn chrono_lite_stamp() -> String {
    // Local wall time without pulling chrono into main — match daemon style.
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Prefer libc localtime for a readable stamp.
    unsafe {
        let mut t = secs as libc::time_t;
        let tm = libc::localtime(&mut t);
        if tm.is_null() {
            return format!("unix:{secs}");
        }
        let tm = *tm;
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

/// `--help`/`-h` anywhere must print usage and exit — never fall through to
/// a verb. `seance upgrade --help` used to upgrade the daemon, `restart-gui
/// --help` killed the GUI, and `seance --help` from an agent's shell opened
/// the app and hung its caller. `ctl`, `web` and `replay` own their help.
fn wants_top_help(args: &[String]) -> bool {
    let first = args.get(1).map(String::as_str);
    if matches!(first, Some("--help" | "-h" | "help")) {
        return true;
    }
    !matches!(first, Some("ctl" | "web" | "replay" | "feature-request"))
        && args[1..].iter().any(|a| a == "--help" || a == "-h")
}

fn print_top_help() {
    println!(
        "seance {} — human + agent co-working terminals

USAGE:
    seance                      open the app (local daemon, or the saved remote host)
    seance --local | --remote HOST
    seance ctl <command> …      control plane (`seance ctl help`, `seance ctl skill`)
    seance web [--help]         websocket bridge + web client
    seance replay [--help]      export / list / edit session recordings
    seance feature-request --title T --body B   open a prefilled feature request
    seance upgrade              hot-swap the daemon binary; sessions survive
    seance restart-gui          restart only the GUI; daemon + sessions stay up
    seance daemon               run the session daemon in the foreground
    seance --version",
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod top_help_tests {
    use super::wants_top_help;

    fn argv(v: &[&str]) -> Vec<String> {
        std::iter::once("seance")
            .chain(v.iter().copied())
            .map(String::from)
            .collect()
    }

    #[test]
    fn help_anywhere_never_reaches_a_verb() {
        for a in [
            &["--help"][..],
            &["-h"],
            &["help"],
            &["upgrade", "--help"],
            &["restart-gui", "-h"],
            &["daemon", "--help"],
            &["--remote", "host", "--help"],
        ] {
            assert!(wants_top_help(&argv(a)), "{a:?}");
        }
        for a in [
            &[][..],
            &["ctl", "send", "--help"],
            &["web", "--help"],
            &["replay", "-h"],
            &["upgrade"],
        ] {
            assert!(!wants_top_help(&argv(a)), "{a:?}");
        }
    }
}
