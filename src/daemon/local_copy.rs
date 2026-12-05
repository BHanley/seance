//! The local daemon on a Mac runs from its own copy of the binary, not from
//! inside Seance.app. A daemon that runs from `Seance.app/Contents/MacOS`
//! keeps the bundle "in use", so Finder refuses to replace the app when you
//! drag a new one over it. The copy lives in
//! `~/Library/Application Support/Seance/bin/seance-<version>`; the app only
//! reads its own binary at launch.
//!
//! Only the current and the previous copy are kept. An older copy goes once
//! no process runs from it.
//!
//! A signed build also carries `Contents/Helpers/Seance Helper.app`, a bundle
//! around the same binary with its own steady identity
//! (`xyz.ham.seance.helper`). The daemon then runs from a copy of that bundle
//! in `helper/<version>/`, so a Screen Recording grant given to "Seance
//! Helper" once survives every update: macOS keys a bare binary by its path,
//! which changes each version, but a bundle by its id and signature.

use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

const PREFIX: &str = "seance-";
/// The copy for this version, and the one before it (a daemon from the old
/// version may still be running until sessions are restarted).
const KEEP: usize = 2;
/// The helper bundle's folder name, inside the app and in each version folder.
pub const HELPER_APP: &str = "Seance Helper.app";

/// File name of the copy for `version`.
pub fn copy_name(version: &str) -> String {
    format!("{PREFIX}{version}")
}

/// Is `exe` the main binary of Seance's `.app`? The helper bundle is not: it
/// is already the daemon's copy, so it never copies itself again and is never
/// taken for the app to update.
pub fn in_bundle(exe: &Path) -> bool {
    let p = exe.to_string_lossy();
    p.contains(".app/Contents/MacOS/") && !p.contains(&format!("/{HELPER_APP}/"))
}

/// The helper bundle inside the app `exe` runs from, when the build has one
/// (signed builds); older and ad-hoc builds have none.
pub fn helper_source(exe: &Path) -> Option<PathBuf> {
    let bundle = exe.parent()?.parent()?.join("Helpers").join(HELPER_APP);
    helper_exe(&bundle).is_file().then_some(bundle)
}

/// The binary inside a helper bundle.
pub fn helper_exe(bundle: &Path) -> PathBuf {
    bundle.join("Contents/MacOS/seance")
}

/// The version a copy's file name carries; none for anything else in the
/// folder (temp files, strays), which are never pruned.
fn version_of(name: &str) -> Option<&str> {
    let v = name.strip_prefix(PREFIX)?;
    crate::update::parse_version(v).map(|_| v)
}

/// Which of `names` (the folder's files) to remove: everything but `current`
/// and the newest other version.
pub fn prune_plan(names: &[String], current: &str) -> Vec<String> {
    prune_by(names, current, version_of)
}

/// The same for the helper folder, whose entries are bare version names.
pub fn prune_versions(names: &[String], current: &str) -> Vec<String> {
    prune_by(names, current, |n| {
        crate::update::parse_version(n).map(|_| n)
    })
}

fn prune_by(names: &[String], current: &str, version_of: fn(&str) -> Option<&str>) -> Vec<String> {
    let mut others: Vec<(Vec<u64>, &String)> = names
        .iter()
        .filter_map(|n| {
            let v = version_of(n)?;
            (v != current).then(|| (crate::update::parse_version(v).unwrap_or_default(), n))
        })
        .collect();
    others.sort_by(|a, b| b.0.cmp(&a.0));
    others
        .into_iter()
        .skip(KEEP - 1)
        .map(|(_, n)| n.clone())
        .collect()
}

fn same_bytes(a: &Path, b: &Path) -> bool {
    let (Ok(fa), Ok(fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else {
        return false;
    };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ra, mut rb) = (std::io::BufReader::new(fa), std::io::BufReader::new(fb));
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let (Ok(na), Ok(nb)) = (ra.read(&mut ba), rb.read(&mut bb)) else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// Copy `src` to `dest` through a temp name and a rename, so a launch never
/// sees half a binary and a daemon already running `dest` keeps its inode.
fn install_copy(src: &Path, dest: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::copy(src, &tmp).with_context(|| format!("copy to {}", tmp.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    sign_if_needed(src, &tmp);
    std::fs::rename(&tmp, dest).with_context(|| format!("rename to {}", dest.display()))?;
    Ok(())
}

/// What to do about a copy: sign it ad-hoc again, or leave it as it is. Only
/// an ad-hoc source whose copy no longer verifies is re-signed. A source with a
/// real signature (the release's own certificate) is never downgraded to
/// ad-hoc: that would hand macOS a different identity for the daemon and its
/// permission grants would be asked for again.
pub fn needs_adhoc_sign(copy_verifies: bool, source_is_adhoc: bool) -> bool {
    !copy_verifies && source_is_adhoc
}

/// Is this Mach-O ad-hoc signed (or not signed at all)?
fn is_adhoc(path: &Path) -> bool {
    let out = std::process::Command::new("codesign")
        .arg("-dv")
        .arg(path)
        .output();
    let Ok(o) = out else { return true };
    let text = String::from_utf8_lossy(&o.stderr);
    text.contains("Signature=adhoc") || text.contains("not signed at all")
}

/// A copied Mach-O keeps its embedded signature. When the copy no longer
/// verifies and the source was only ad-hoc signed, sign it again (ad-hoc is
/// enough for a process the app starts); see [`needs_adhoc_sign`].
fn sign_if_needed(src: &Path, path: &Path) {
    let ok = std::process::Command::new("codesign")
        .arg("-v")
        .arg(path)
        .output()
        .is_ok_and(|o| o.status.success());
    if needs_adhoc_sign(ok, is_adhoc(src)) {
        let _ = std::process::Command::new("codesign")
            .args(["--force", "-s", "-"])
            .arg(path)
            .output();
    } else if !ok {
        eprintln!(
            "[seance] the daemon copy {} does not verify, but it carries the release's signature, so it is left as it is",
            path.display()
        );
    }
}

/// The file the daemon copy is made from. A signed release carries the daemon
/// as `Contents/Resources/seance-daemon`, signed on its own (a bundle's main
/// executable is bound to the bundle's Info.plist, so a loose copy of it does
/// not verify). Without that file (ad-hoc and dev builds) it is the running
/// binary, as before.
pub fn daemon_source(exe: &Path) -> PathBuf {
    exe.parent()
        .and_then(Path::parent)
        .map(|contents| contents.join("Resources/seance-daemon"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| exe.to_path_buf())
}

/// Does any process run from `path`?
fn in_use(path: &Path) -> bool {
    let p = path.to_string_lossy();
    std::process::Command::new("ps")
        .args(["-axo", "command="])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l == p || l.starts_with(&format!("{p} ")))
        })
        .unwrap_or(true)
}

/// `~/Library/Application Support/Seance/cli`: holds a `seance` link to the
/// current daemon copy, put ahead of PATH for panes (and Invoke), because a
/// drag-installed app has no `seance` on PATH and Claude is told to run
/// `seance ctl finish`.
pub fn cli_dir() -> Option<PathBuf> {
    Some(bin_dir()?.parent()?.join("cli"))
}

fn link_cli(dest: &Path) {
    let Some(dir) = cli_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    let link = dir.join("seance");
    let _ = std::fs::remove_file(&link);
    let _ = std::os::unix::fs::symlink(dest, &link);
}

/// Copy the helper bundle whole (`ditto` keeps its signature) to `dest`,
/// through a temp name. A bundle already there moves aside first; a daemon
/// running from it keeps its open binary.
fn install_bundle(src: &Path, dest: &Path) -> Result<()> {
    let dir = dest.parent().context("helper folder")?;
    std::fs::create_dir_all(dir)?;
    let pid = std::process::id();
    let (tmp, old) = (
        dir.join(format!(".tmp-{pid}")),
        dir.join(format!(".old-{pid}")),
    );
    let _ = std::fs::remove_dir_all(&tmp);
    let ok = std::process::Command::new("ditto")
        .arg(src)
        .arg(&tmp)
        .status()
        .is_ok_and(|s| s.success());
    anyhow::ensure!(ok, "ditto {} failed", src.display());
    if dest.exists() {
        std::fs::rename(dest, &old)?;
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("rename to {}", dest.display()))?;
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Is the bundle at `dest` the same build as `src`? The binary carries the
/// signature, Info.plist the identity.
fn same_bundle(src: &Path, dest: &Path) -> bool {
    same_bytes(&helper_exe(src), &helper_exe(dest))
        && same_bytes(
            &src.join("Contents/Info.plist"),
            &dest.join("Contents/Info.plist"),
        )
}

fn helper_root() -> Option<PathBuf> {
    Some(bin_dir()?.parent()?.join("helper"))
}

/// This version's helper binary under Application Support, when it is there.
pub fn installed_helper_exe() -> Option<PathBuf> {
    let exe = helper_exe(
        &helper_root()?
            .join(env!("CARGO_PKG_VERSION"))
            .join(HELPER_APP),
    );
    exe.is_file().then_some(exe)
}

/// Should a daemon running from `current` move into the helper? Only when it
/// runs from somewhere else (the plain bin/ copy a `seance upgrade` started)
/// and the helper is there; inside the helper it never moves again.
pub fn move_into_helper(current: &Path, helper: Option<&Path>) -> Option<PathBuf> {
    let helper = helper?;
    (!current
        .to_string_lossy()
        .contains(&format!("/{HELPER_APP}/")))
    .then(|| helper.to_path_buf())
}

/// Before `seance upgrade` from an app: refresh the plain copy the running
/// daemon will start (its own path), and the helper copy the new daemon then
/// moves into. Returns both paths.
pub fn prepare_upgrade(app_exe: &Path) -> Result<(PathBuf, Option<PathBuf>)> {
    let bin = ensure_copy(app_exe)?;
    let helper = match helper_source(app_exe) {
        Some(h) => Some(ensure_helper(&h)?),
        None => None,
    };
    Ok((bin, helper))
}

/// What `seance upgrade --dry-run` reports, without writing anything.
pub fn upgrade_plan(app_exe: &Path) -> Vec<String> {
    let version = env!("CARGO_PKG_VERSION");
    let mut out = Vec::new();
    let Some(bin) = bin_dir().map(|d| d.join(copy_name(version))) else {
        return vec!["no home folder".into()];
    };
    let fresh = bin.is_file() && same_bytes(&daemon_source(app_exe), &bin);
    out.push(format!(
        "the running daemon restarts from {} ({})",
        bin.display(),
        if fresh {
            "already this build"
        } else {
            "upgrade refreshes it from this app first"
        }
    ));
    match (helper_source(app_exe), helper_root()) {
        (Some(src), Some(root)) => {
            let dest = root.join(version).join(HELPER_APP);
            let same = helper_exe(&dest).is_file() && same_bundle(&src, &dest);
            out.push(format!(
                "then moves into {} ({})",
                helper_exe(&dest).display(),
                if same {
                    "already this build"
                } else {
                    "upgrade copies it from this app first"
                }
            ));
        }
        _ => out.push("this app has no Seance Helper: the daemon stays on the plain copy".into()),
    }
    out
}

fn ensure_helper(src: &Path) -> Result<PathBuf> {
    let root = helper_root().context("no home folder")?;
    let version = env!("CARGO_PKG_VERSION");
    let dest = root.join(version).join(HELPER_APP);
    if !(helper_exe(&dest).is_file() && same_bundle(src, &dest)) {
        install_bundle(src, &dest)?;
    }
    let exe = helper_exe(&dest);
    link_cli(&exe);
    let names: Vec<String> = std::fs::read_dir(&root)?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    for old in prune_versions(&names, version) {
        let path = root.join(old);
        if !in_use(&helper_exe(&path.join(HELPER_APP))) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
    Ok(exe)
}

fn bin_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join("Library/Application Support/Seance/bin"))
}

/// The binary the local daemon runs: this build's copy under Application
/// Support when the app runs from a bundle on a Mac, else the running binary
/// itself (dev builds, Linux). Any trouble making the copy falls back to the
/// running binary, so the daemon still starts.
pub fn local_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    if !cfg!(target_os = "macos") || !in_bundle(&exe) {
        return Ok(exe);
    }
    // Invoke (the phone chat) is carried inside the app: unpack it beside the
    // daemon copy so the app itself is never what runs.
    crate::invoke::stage_from_bundle(&exe);
    if let Some(helper) = helper_source(&exe) {
        match ensure_helper(&helper) {
            Ok(copy) => return Ok(copy),
            Err(e) => {
                eprintln!("[seance] could not set up Seance Helper, using the plain copy: {e:#}")
            }
        }
    }
    match ensure_copy(&exe) {
        Ok(copy) => Ok(copy),
        Err(e) => {
            eprintln!("[seance] could not make the daemon copy, running from the app: {e:#}");
            Ok(exe)
        }
    }
}

fn ensure_copy(exe: &Path) -> Result<PathBuf> {
    let dir = bin_dir().context("no home folder")?;
    std::fs::create_dir_all(&dir)?;
    let version = env!("CARGO_PKG_VERSION");
    let dest = dir.join(copy_name(version));
    // A same-version rebuild differs byte for byte, so the name alone is not
    // enough to reuse a copy.
    let src = daemon_source(exe);
    if !(dest.is_file() && same_bytes(&src, &dest)) {
        install_copy(&src, &dest)?;
    }
    // Invoke finds `seance` here; a personal setup's panes keep their own PATH.
    link_cli(&dest);
    let names: Vec<String> = std::fs::read_dir(&dir)?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    for old in prune_plan(&names, version) {
        let path = dir.join(old);
        if !in_use(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_real_signature_is_never_downgraded_to_ad_hoc() {
        // (copy verifies, source is ad-hoc)
        assert!(!needs_adhoc_sign(true, true)); // fine as it is
        assert!(!needs_adhoc_sign(true, false));
        // The old behavior for ad-hoc builds: a copy that no longer verifies is signed again.
        assert!(needs_adhoc_sign(false, true));
        // The release's own certificate: never replaced by ad-hoc, verified or not.
        assert!(!needs_adhoc_sign(false, false));
    }

    #[test]
    fn the_daemon_is_copied_from_the_signed_standalone_file_when_the_app_has_one() {
        let d = std::env::temp_dir().join(format!("seance-daemon-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let macos = d.join("Seance.app/Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::create_dir_all(d.join("Seance.app/Contents/Resources")).unwrap();
        let exe = macos.join("seance");
        std::fs::write(&exe, b"main").unwrap();
        // No standalone file (ad-hoc and dev builds): the running binary.
        assert_eq!(daemon_source(&exe), exe);
        let standalone = d.join("Seance.app/Contents/Resources/seance-daemon");
        std::fs::write(&standalone, b"daemon").unwrap();
        assert_eq!(daemon_source(&exe), standalone);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_copy_is_named_for_its_version() {
        assert_eq!(copy_name("0.27.3"), "seance-0.27.3");
    }

    #[test]
    fn only_a_bundle_binary_gets_a_copy() {
        assert!(in_bundle(Path::new(
            "/Applications/Seance.app/Contents/MacOS/seance"
        )));
        assert!(in_bundle(Path::new(
            "/Users/a/Seance 2.app/Contents/MacOS/seance"
        )));
        assert!(!in_bundle(Path::new("/Users/a/work/target/release/seance")));
    }

    #[test]
    fn the_helper_never_copies_itself_again() {
        // Run from its own copy, or from inside the app: never "the app".
        assert!(!in_bundle(Path::new(
            "/Users/a/Library/Application Support/Seance/helper/0.28.35/Seance Helper.app/Contents/MacOS/seance"
        )));
        assert!(!in_bundle(Path::new(
            "/Applications/Seance.app/Contents/Helpers/Seance Helper.app/Contents/MacOS/seance"
        )));
    }

    #[test]
    fn the_helper_is_found_only_when_the_app_carries_one() {
        let d = std::env::temp_dir().join(format!("seance-helper-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let exe = d.join("Seance.app/Contents/MacOS/seance");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"main").unwrap();
        assert_eq!(helper_source(&exe), None);
        let bundle = d.join("Seance.app/Contents/Helpers").join(HELPER_APP);
        // A folder without the binary does not count.
        std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        assert_eq!(helper_source(&exe), None);
        std::fs::write(helper_exe(&bundle), b"daemon").unwrap();
        assert_eq!(helper_source(&exe), Some(bundle));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_daemon_moves_into_the_helper_once() {
        let helper = Path::new("/h/helper/0.28.34/Seance Helper.app/Contents/MacOS/seance");
        // Started from the plain copy (an upgrade): moves.
        assert_eq!(
            move_into_helper(Path::new("/h/bin/seance-0.28.34"), Some(helper)),
            Some(helper.to_path_buf())
        );
        // Already inside: never again (no exec loop).
        assert_eq!(move_into_helper(helper, Some(helper)), None);
        // No helper (older and coworker builds): stays.
        assert_eq!(
            move_into_helper(Path::new("/h/bin/seance-0.28.34"), None),
            None
        );
    }

    #[test]
    fn helper_versions_keep_current_and_previous() {
        let all = names(&["0.28.34", "0.28.35", "0.28.33", ".tmp-12", "notes"]);
        assert_eq!(prune_versions(&all, "0.28.35"), ["0.28.33"]);
        // An older app dragged back in keeps the newer folder.
        let all = names(&["0.28.36", "0.28.35", "0.28.34"]);
        assert_eq!(prune_versions(&all, "0.28.35"), ["0.28.34"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_helper_bundle_is_installed_whole_and_a_changed_build_replaces_it() {
        let d = std::env::temp_dir().join(format!("seance-helper-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let src = d.join("src").join(HELPER_APP);
        std::fs::create_dir_all(src.join("Contents/MacOS")).unwrap();
        std::fs::write(src.join("Contents/Info.plist"), b"plist").unwrap();
        std::fs::write(helper_exe(&src), b"build one").unwrap();
        let dest = d.join("helper/9.9.9").join(HELPER_APP);
        install_bundle(&src, &dest).unwrap();
        assert!(same_bundle(&src, &dest));
        std::fs::write(helper_exe(&src), b"build two").unwrap();
        assert!(!same_bundle(&src, &dest));
        install_bundle(&src, &dest).unwrap();
        assert!(same_bundle(&src, &dest));
        // Only the bundle is left: no temp or old folder.
        let left: Vec<_> = std::fs::read_dir(d.join("helper/9.9.9"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(left.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn current_and_previous_stay_and_older_ones_go() {
        let all = names(&[
            "seance-0.27.1",
            "seance-0.27.3",
            "seance-0.26.9",
            "seance-0.27.2",
        ]);
        let mut gone = prune_plan(&all, "0.27.3");
        gone.sort();
        assert_eq!(gone, ["seance-0.26.9", "seance-0.27.1"]);
        // Ordering is by number, not text: 0.9.x is older than 0.27.
        let all = names(&["seance-0.9.5", "seance-0.27.3", "seance-0.27.2"]);
        assert_eq!(prune_plan(&all, "0.27.3"), ["seance-0.9.5"]);
    }

    #[test]
    fn a_newer_copy_than_this_build_counts_as_the_other_one_kept() {
        // The user dragged an older app back in: the newer copy stays.
        let all = names(&["seance-0.27.3", "seance-0.27.2", "seance-0.27.1"]);
        assert_eq!(prune_plan(&all, "0.27.2"), ["seance-0.27.1"]);
    }

    #[test]
    fn strays_in_the_folder_are_left_alone() {
        let all = names(&[
            "seance-0.27.3",
            "seance-0.27.3.tmp-123",
            "notes.txt",
            "seance-x",
        ]);
        assert!(prune_plan(&all, "0.27.3").is_empty());
    }

    #[test]
    fn a_copy_is_installed_whole_and_a_changed_build_is_noticed() {
        let dir = std::env::temp_dir().join(format!("seance-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("src"), dir.join("seance-9.9.9"));
        std::fs::write(&src, b"build one").unwrap();
        install_copy(&src, &dest).unwrap();
        assert!(same_bytes(&src, &dest));
        // No temp file left behind.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::write(&src, b"build two").unwrap();
        assert!(!same_bytes(&src, &dest));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
