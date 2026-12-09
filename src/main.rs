mod caret;
mod daemon;
mod doctor;
mod paste;
mod store;
mod ui;

use std::path::PathBuf;

/// Sockets live in the per-user runtime dir; a shared /tmp name could be hijacked.
pub fn socket_path(name: &str) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join(name),
        None => {
            eprintln!("vclip: XDG_RUNTIME_DIR is not set");
            std::process::exit(1);
        }
    }
}

/// One command to the daemon, e.g. `caret` or `status`, and its one-line reply. `None` when the
/// daemon is not running; a daemon that does not answer in time gives an empty reply.
pub fn query(cmd: &str) -> Option<String> {
    use std::io::{BufRead, BufReader, Write};
    let mut s = std::os::unix::net::UnixStream::connect(socket_path("vclip.sock")).ok()?;
    let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let mut line = String::new();
    if writeln!(s, "{cmd}").is_ok() {
        let _ = BufReader::new(s).read_line(&mut line);
    }
    Some(line)
}

fn main() {
    let res = match std::env::args().nth(1).as_deref() {
        Some("daemon") => daemon::run(),
        Some("show") | None => ui::toggle(),
        Some("doctor") => doctor::run(),
        _ => {
            eprintln!(
                "usage: vclip [show|daemon|doctor]\n  show    toggle the clipboard picker (bind to Super+V)\n  daemon  watch the clipboard and keep history\n  doctor  check what vclip needs, one ok/warn/fail line each"
            );
            std::process::exit(2);
        }
    };
    if let Err(e) = res {
        eprintln!("vclip: {e}");
        std::process::exit(1);
    }
}
