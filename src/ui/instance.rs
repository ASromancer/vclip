//! One picker at a time: the toggle socket `vclip-ui.sock` and closing the open picker.

use super::*;

/// The toggle socket. `vclip show` binds `vclip-ui.sock`; a second `vclip show` finds it taken
/// and asks the owner to close. `OPEN`: this process is the picker that still owns the path.
pub(super) static OPEN: AtomicBool = AtomicBool::new(false);
/// The picker's egui context, once its window exists.
pub(super) static CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
/// (device, inode) of the socket file this process bound, so it never unlinks a newer one.
pub(super) static SOCK_ID: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();

pub(super) fn sock_id(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Unlink `path` only if it is still the socket this process bound.
pub(super) fn release(path: &std::path::Path) {
    if SOCK_ID.get().is_some_and(|id| sock_id(path) == Some(*id)) {
        let _ = std::fs::remove_file(path);
    }
}

/// Close the picker; returns whether it was still open. The socket goes away at once, not
/// when the process exits: GL teardown takes a moment, and a Super+V in that window must open
/// a new picker instead of "closing" this one again.
pub(super) fn close() -> bool {
    let was_open = OPEN.swap(false, Ordering::SeqCst);
    if was_open {
        release(&crate::socket_path("vclip-ui.sock"));
    }
    if let Some(ctx) = CTX.get() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }
    was_open
}

/// Ask the picker that owns `sock` to close: `Some(true)` it was open and is closing now,
/// `Some(false)` it was already closing, `None` nobody answered (left over from a crash).
pub(super) fn ask_close(sock: &std::path::Path) -> Option<bool> {
    use std::io::{BufRead, BufReader};
    let mut s = UnixStream::connect(sock).ok()?;
    // A live picker answers from its listener thread within milliseconds, even while starting.
    s.set_read_timeout(Some(std::time::Duration::from_secs(1)))
        .ok()?;
    s.write_all(b"close\n").ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    match line.trim() {
        "closed" => Some(true),
        "closing" => Some(false),
        _ => None,
    }
}

/// Bind `sock`, or `None` when it belongs to an open picker, which has now been asked to close
/// ("Super+V again"). If that picker is already closing, wait for it to let go of the path.
/// Binding first means only one of two near-simultaneous runs can own the path.
pub(super) fn acquire(sock: &std::path::Path) -> std::io::Result<Option<UnixListener>> {
    for _ in 0..100 {
        match UnixListener::bind(sock) {
            Ok(l) => return Ok(Some(l)),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => match ask_close(sock) {
                Some(true) => return Ok(None),
                Some(false) => std::thread::sleep(std::time::Duration::from_millis(20)),
                None => {
                    let _ = std::fs::remove_file(sock);
                }
            },
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(
        "the previous picker did not let go of its socket",
    ))
}

#[test]
fn acquire_toggles_and_waits() {
    let dir = std::env::temp_dir().join(format!("vclip-sock-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let sock = dir.join("ui.sock");
    // Free path: bound.
    assert!(acquire(&sock).unwrap().is_some());
    // Stale path (bound, then the owner went away): replaced.
    assert!(acquire(&sock).unwrap().is_some());
    // An open picker answers "closed": this run only closes it.
    let l = acquire(&sock).unwrap().unwrap();
    let t = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.write_all(b"closed\n").unwrap();
    });
    assert!(acquire(&sock).unwrap().is_none());
    t.join().unwrap();
    // A closing picker answers "closing" and then unlinks: this run waits and binds.
    let _ = std::fs::remove_file(&sock);
    let l = acquire(&sock).unwrap().unwrap();
    let path = sock.clone();
    let t = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.write_all(b"closing\n").unwrap();
        std::fs::remove_file(&path).unwrap();
    });
    assert!(acquire(&sock).unwrap().is_some());
    t.join().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
