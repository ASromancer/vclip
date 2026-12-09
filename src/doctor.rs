//! `vclip doctor`: what stands between Super+V and a paste, one `ok|warn|fail` line per check.
//! It only looks at metadata: no clipboard content is read or printed.

use crate::store;
use std::path::Path;
use std::process::Command;

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut failed = false;
    let mut line = |level: &str, msg: &str| {
        failed |= level == "fail";
        println!("{level:<4} {msg}");
    };

    match crate::query("status") {
        None => line(
            "fail",
            "daemon not running: systemctl --user status vclip; journalctl --user -u vclip",
        ),
        Some(s) if s.trim().is_empty() => line(
            "warn",
            "daemon running but does not answer `status` (an older vclip? restart it)",
        ),
        Some(s) => {
            line("ok", &format!("daemon running ({})", s.trim()));
            if s.contains("uinput=denied") {
                line(
                    "fail",
                    "the daemon cannot write /dev/uinput: auto-paste is off (README: Access to /dev/uinput)",
                );
            }
            if s.contains("caret=off") {
                line(
                    "warn",
                    "the daemon has no IBus connection: the picker opens at the fallback spot",
                );
            }
        }
    }

    match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
        Ok(_) => line("ok", "/dev/uinput is writable"),
        Err(e) => line(
            "fail",
            &format!(
                "/dev/uinput is not writable ({e}): auto-paste is off (README: Access to /dev/uinput)"
            ),
        ),
    }

    let display = std::env::var("DISPLAY").unwrap_or_default();
    match x11rb::connect(None) {
        Ok(_) => line("ok", &format!("X display {display} reachable")),
        Err(e) => line(
            "fail",
            &format!("cannot connect to X display {display:?} ({e}): vclip needs Xwayland"),
        ),
    }

    let ibus = Command::new("ibus").arg("address").output();
    match ibus.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()) {
        Ok(a) if a.starts_with("unix:") => line("ok", "IBus is running"),
        _ => line(
            "warn",
            "IBus is not running: the picker cannot open at the text cursor",
        ),
    }

    for var in ["GTK_IM_MODULE", "QT_IM_MODULE"] {
        match std::env::var(var) {
            Ok(v) if v == "ibus" => line(
                "warn",
                &format!(
                    "{var}=ibus: apps may report the text cursor relative to their window, so the \
                     picker opens at the fallback spot (README: Troubleshooting)"
                ),
            ),
            Ok(v) => line("ok", &format!("{var}={v}")),
            Err(_) => line("ok", &format!("{var} is not set")),
        }
    }

    let shortcut = super_v();
    match &shortcut {
        None => line("warn", "gsettings not available: Super+V not checked"),
        Some((Some(cmd), _)) if cmd.contains("vclip") => line("ok", &format!("Super+V runs {cmd}")),
        Some((Some(cmd), _)) => line("fail", &format!("Super+V runs {cmd}, not vclip")),
        Some((None, _)) => line("fail", "no custom shortcut on Super+V: run install.sh"),
    }
    if shortcut.is_some_and(|(_, tray)| tray) {
        line("warn", "GNOME's notification list is also bound to Super+V");
    }

    let data = store::data_dir();
    let paths = [
        data.clone(),
        store::images_dir(),
        store::history_path(),
        data.join("settings.json"),
    ];
    let bad = not_private(&paths.iter().map(|p| p.as_path()).collect::<Vec<_>>());
    if bad.is_empty() {
        line("ok", &format!("{} is private to you", data.display()));
    }
    for b in bad {
        line("warn", &b);
    }

    if failed {
        std::process::exit(1);
    }
    Ok(())
}

/// (command of the custom shortcut on Super+V, whether GNOME's notification list also has it).
fn super_v() -> Option<(Option<String>, bool)> {
    let gsettings = |args: &[&str]| {
        let o = Command::new("gsettings").args(args).output().ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let key = "org.gnome.settings-daemon.plugins.media-keys";
    let mut cmd = None;
    for path in parse_strv(&gsettings(&["get", key, "custom-keybindings"])?) {
        let schema = format!("{key}.custom-keybinding:{path}");
        let binding = gsettings(&["get", &schema, "binding"]).unwrap_or_default();
        if unquote(&binding).eq_ignore_ascii_case("<super>v") {
            cmd = gsettings(&["get", &schema, "command"]).map(|c| unquote(&c).to_owned());
        }
    }
    let tray = gsettings(&["get", "org.gnome.shell.keybindings", "toggle-message-tray"])
        .is_some_and(|t| t.to_lowercase().contains("'<super>v'"));
    Some((cmd, tray))
}

/// gsettings' `['/a/', '/b/']` (or `@as []`) as a list.
fn parse_strv(s: &str) -> Vec<String> {
    s.split('\'').skip(1).step_by(2).map(String::from).collect()
}

/// gsettings prints strings quoted: `'x'`, or `"x"` when x holds a single quote.
fn unquote(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .or_else(|| s.strip_prefix('"').and_then(|t| t.strip_suffix('"')))
        .unwrap_or(s)
}

/// A line for each existing path that others can read or write (group/other bits set).
fn not_private(paths: &[&Path]) -> Vec<String> {
    use std::os::unix::fs::PermissionsExt;
    paths
        .iter()
        .filter_map(|p| {
            let mode = std::fs::metadata(p).ok()?.permissions().mode() & 0o777;
            let want = if p.is_dir() { 0o700 } else { 0o600 };
            (mode & 0o077 != 0).then(|| {
                format!(
                    "{} is mode {mode:o}, others can read it: chmod {want:o} it",
                    p.display()
                )
            })
        })
        .collect()
}

#[test]
fn strv_parsing() {
    assert_eq!(parse_strv("@as []"), Vec::<String>::new());
    assert_eq!(parse_strv("['/a/', '/b/']"), ["/a/", "/b/"]);
    assert_eq!(unquote("'<Super>v'"), "<Super>v");
    assert_eq!(unquote("\"'/x y/vclip' show\""), "'/x y/vclip' show");
}

#[test]
fn private_files() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("vclip-doctor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("history.json");
    std::fs::write(&file, b"[]").unwrap();
    let set = |p: &std::path::Path, m| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap()
    };
    set(&dir, 0o700);
    set(&file, 0o600);
    let missing = dir.join("settings.json");
    assert!(not_private(&[&dir, &file, &missing]).is_empty());
    set(&file, 0o644);
    set(&dir, 0o755);
    assert_eq!(not_private(&[&dir, &file, &missing]).len(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}
