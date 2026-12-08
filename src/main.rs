mod caret;
mod daemon;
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

fn main() {
    let res = match std::env::args().nth(1).as_deref() {
        Some("daemon") => daemon::run(),
        Some("show") | None => ui::toggle(),
        _ => {
            eprintln!(
                "usage: vclip [show|daemon]\n  show    toggle the clipboard picker (bind to Super+V)\n  daemon  watch the clipboard and keep history"
            );
            std::process::exit(2);
        }
    };
    if let Err(e) = res {
        eprintln!("vclip: {e}");
        std::process::exit(1);
    }
}
