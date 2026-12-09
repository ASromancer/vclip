//! Integration tests for the daemon's X11 side: the real binary against a fake selection owner.
//!
//! They need a throwaway X server and only run when `VCLIP_TEST_DISPLAY` names one:
//!
//! ```sh
//! xvfb-run -a sh -c 'VCLIP_TEST_DISPLAY="$DISPLAY" cargo test'
//! ```
//!
//! Never point it at a desktop session: the fake owner takes the real clipboard and a running
//! vclip daemon would store the test data. Xwayland displays and `:0` are refused.
//! The daemon runs with an empty environment and its own HOME, XDG_DATA_HOME and
//! XDG_RUNTIME_DIR, so it never sees the user's history, sockets or IBus.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

/// Every test shares one X server and its CLIPBOARD, so they run one at a time.
static X: Mutex<()> = Mutex::new(());

/// The test display and the lock on it, or `None` (test skipped) without `VCLIP_TEST_DISPLAY`.
fn display() -> Option<(String, MutexGuard<'static, ()>)> {
    let Ok(d) = std::env::var("VCLIP_TEST_DISPLAY") else {
        eprintln!("skipped: VCLIP_TEST_DISPLAY is not set");
        return None;
    };
    assert!(
        !matches!(d.as_str(), ":0" | ":0.0"),
        "refusing to test on {d}: it is usually the desktop session"
    );
    let (conn, _) = x11rb::connect(Some(&d)).expect("cannot connect to VCLIP_TEST_DISPLAY");
    assert!(
        conn.extension_information("XWAYLAND").unwrap().is_none(),
        "refusing to test on {d}: it is Xwayland, i.e. a desktop session"
    );
    let guard = X.lock().unwrap_or_else(|e| e.into_inner());
    Some((d, guard))
}

fn temp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vclip-it-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["home", "data", "run"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    dir
}

fn wait_until<T>(what: &str, timeout: Duration, mut f: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A `vclip daemon` process in a private set of directories; killed on drop.
struct Daemon {
    child: Child,
    dir: PathBuf,
    owns_dir: bool,
}

impl Daemon {
    fn start(display: &str) -> Self {
        let mut d = Self::spawn(display, &temp_dir(), true);
        d.wait_ready();
        d
    }

    fn spawn(display: &str, dir: &Path, owns_dir: bool) -> Self {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("daemon.log"))
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_vclip"))
            .arg("daemon")
            .env_clear()
            .env("DISPLAY", display)
            // xvfb-run hands out a cookie for its server.
            .envs(std::env::var_os("XAUTHORITY").map(|a| ("XAUTHORITY", a)))
            .env("HOME", dir.join("home"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_RUNTIME_DIR", dir.join("run"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        Self {
            child,
            dir: dir.to_owned(),
            owns_dir,
        }
    }

    /// The listener thread starts after the X setup, so an answer means captures are watched.
    fn wait_ready(&mut self) {
        wait_until("the daemon socket", Duration::from_secs(10), || {
            assert!(self.alive(), "daemon exited: {}", self.log());
            self.send("caret").ok().filter(|r| !r.is_empty())
        });
    }

    /// One command; returns once the daemon has handled it and closed the connection.
    fn send(&self, cmd: &str) -> std::io::Result<String> {
        use std::io::{Read, Write};
        let mut s = std::os::unix::net::UnixStream::connect(self.dir.join("run/vclip.sock"))?;
        writeln!(s, "{cmd}")?;
        let mut out = String::new();
        s.read_to_string(&mut out)?;
        Ok(out)
    }

    fn data(&self) -> PathBuf {
        self.dir.join("data/vclip")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("daemon.log")).unwrap_or_default()
    }

    fn history(&self) -> Vec<Value> {
        std::fs::read(self.data().join("history.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Wait until an entry with this content is stored; returns the whole history.
    fn wait_for(&self, content: &str) -> Vec<Value> {
        wait_until(content, Duration::from_secs(10), || {
            let h = self.history();
            h.iter().any(|e| e["content"] == content).then_some(h)
        })
    }

    fn rss_kb(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        status
            .lines()
            .find_map(|l| l.strip_prefix("VmRSS:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse().ok())
            .unwrap()
    }

    fn alive(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if self.owns_dir && !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn atom(conn: &RustConnection, name: &str) -> Atom {
    conn.intern_atom(false, name.as_bytes())
        .unwrap()
        .reply()
        .unwrap()
        .atom
}

fn window(conn: &RustConnection, screen: usize) -> Window {
    let win = conn.generate_id().unwrap();
    let root = conn.setup().roots[screen].root;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    win
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Answer each request only after this delay.
    Delayed(Duration),
    /// Answer every request in one property.
    Normal,
    /// Send data larger than one chunk with the INCR protocol.
    Incr,
    /// INCR announcing a size of 0 (the announced size is only a lower bound).
    IncrNoSize,
    /// Own the selection but never answer.
    Silent,
}

const CHUNK: usize = 64 * 1024;

/// A selection owner on its own connection, serving CLIPBOARD until it loses it or is dropped.
struct Owner {
    stop: Arc<AtomicBool>,
    /// Set once an INCR transfer has sent its last (empty) chunk.
    sent_all: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Take CLIPBOARD now with these (target name, data) pairs; served from a thread.
fn own(display: &str, targets: &[(&str, &[u8])], mode: Mode) -> Owner {
    let (conn, screen) = x11rb::connect(Some(display)).unwrap();
    let win = window(&conn, screen);
    let clipboard = atom(&conn, "CLIPBOARD");
    let list: Vec<(Atom, Vec<u8>)> = targets
        .iter()
        .map(|(n, d)| (atom(&conn, n), d.to_vec()))
        .collect();
    conn.set_selection_owner(win, clipboard, CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();
    assert_eq!(
        conn.get_selection_owner(clipboard)
            .unwrap()
            .reply()
            .unwrap()
            .owner,
        win
    );
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let sent_all = Arc::new(AtomicBool::new(false));
    let sent_all2 = sent_all.clone();
    let thread = std::thread::spawn(move || {
        while !stop2.load(Ordering::SeqCst) {
            match conn.poll_for_event().unwrap() {
                Some(Event::SelectionRequest(r)) if mode != Mode::Silent => {
                    answer(&conn, &list, mode, &r, &stop2, &sent_all2)
                }
                Some(Event::SelectionClear(_)) => return,
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    });
    Owner {
        stop,
        sent_all,
        thread: Some(thread),
    }
}

fn notify(conn: &RustConnection, r: &SelectionRequestEvent, property: Atom) {
    let ev = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: r.time,
        requestor: r.requestor,
        selection: r.selection,
        target: r.target,
        property,
    };
    conn.send_event(false, r.requestor, EventMask::NO_EVENT, ev)
        .unwrap();
    conn.flush().unwrap();
}

fn answer(
    conn: &RustConnection,
    list: &[(Atom, Vec<u8>)],
    mode: Mode,
    r: &SelectionRequestEvent,
    stop: &AtomicBool,
    sent_all: &AtomicBool,
) {
    if let Mode::Delayed(t) = mode {
        std::thread::sleep(t);
    }
    let prop = if r.property == NONE {
        r.target
    } else {
        r.property
    };
    let targets = atom(conn, "TARGETS");
    if r.target == targets {
        let mut t = vec![targets];
        t.extend(list.iter().map(|(a, _)| *a));
        conn.change_property32(PropMode::REPLACE, r.requestor, prop, AtomEnum::ATOM, &t)
            .unwrap();
        return notify(conn, r, prop);
    }
    let Some((ty, data)) = list.iter().find(|(a, _)| *a == r.target) else {
        return notify(conn, r, NONE);
    };
    if mode == Mode::Normal || data.len() <= CHUNK {
        conn.change_property8(PropMode::REPLACE, r.requestor, prop, *ty, data)
            .unwrap();
        return notify(conn, r, prop);
    }
    // INCR: announce the size, then write one chunk each time the requestor deletes the
    // property, ending with an empty chunk (ICCCM 2.7.2).
    conn.change_window_attributes(
        r.requestor,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .unwrap();
    let incr = atom(conn, "INCR");
    conn.change_property32(
        PropMode::REPLACE,
        r.requestor,
        prop,
        incr,
        &[if mode == Mode::Incr {
            data.len() as u32
        } else {
            0
        }],
    )
    .unwrap();
    notify(conn, r, prop);
    for chunk in data.chunks(CHUNK).chain([&[][..]]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if stop.load(Ordering::SeqCst) || Instant::now() > deadline {
                return; // the requestor gave up
            }
            match conn.poll_for_event().unwrap() {
                Some(Event::PropertyNotify(p))
                    if p.window == r.requestor && p.atom == prop && p.state == Property::DELETE =>
                {
                    break;
                }
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        conn.change_property8(PropMode::REPLACE, r.requestor, prop, *ty, chunk)
            .unwrap();
        conn.flush().unwrap();
    }
    sent_all.store(true, Ordering::SeqCst);
    let _ = conn.change_window_attributes(
        r.requestor,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
    );
    let _ = conn.flush();
}

/// Ask the current CLIPBOARD owner for `target`, like an app pasting: (type name, data).
fn request(display: &str, target: &str) -> Option<(String, Vec<u8>)> {
    request_from(display, "CLIPBOARD", target)
}

fn request_from(display: &str, selection: &str, target: &str) -> Option<(String, Vec<u8>)> {
    let (conn, screen) = x11rb::connect(Some(display)).unwrap();
    let win = window(&conn, screen);
    let (clipboard, target, prop) = (
        atom(&conn, selection),
        atom(&conn, target),
        atom(&conn, "VCLIP_TEST"),
    );
    conn.convert_selection(win, clipboard, target, prop, CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();
    let n = wait_until("SelectionNotify", Duration::from_secs(5), || {
        match conn.poll_for_event().unwrap() {
            Some(Event::SelectionNotify(n)) => Some(n),
            _ => None,
        }
    });
    if n.property == NONE {
        return None;
    }
    let reply = conn
        .get_property(true, win, prop, AtomEnum::ANY, 0, u32::MAX / 4)
        .unwrap()
        .reply()
        .unwrap();
    let name = conn
        .get_atom_name(reply.type_)
        .unwrap()
        .reply()
        .unwrap()
        .name;
    Some((String::from_utf8(name).unwrap(), reply.value))
}

fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn image_path(d: &Daemon, name: &str) -> PathBuf {
    d.data().join("images").join(name)
}

fn image_files(d: &Daemon) -> Vec<PathBuf> {
    std::fs::read_dir(d.data().join("images"))
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Copy `text` as plain UTF8_STRING and wait until it is stored.
fn copy_text(display: &str, d: &Daemon, text: &str) -> Vec<Value> {
    let _o = own(display, &[("UTF8_STRING", text.as_bytes())], Mode::Normal);
    d.wait_for(text)
}

#[test]
fn t1_utf8_text() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let h = copy_text(&x, &d, "xin chào");
    assert_eq!(h.len(), 1);
    assert_eq!(h[0]["kind"], "Text");
    assert_eq!(h[0]["content"], "xin chào");
    assert_eq!(mode_of(&d.data().join("history.json")), 0o600);
}

#[test]
fn t2_incr_1mib_byte_exact() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let text: String = (0..1024 * 1024)
        .map(|i| (b'a' + (i % 26) as u8) as char)
        .collect();
    let _o = own(&x, &[("UTF8_STRING", text.as_bytes())], Mode::Incr);
    let h = d.wait_for(&text);
    assert_eq!(h.len(), 1);
    assert_eq!(h[0]["content"].as_str().unwrap().len(), text.len());
}

#[test]
fn t3_password_hint_not_stored() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    {
        let _o = own(
            &x,
            &[
                ("UTF8_STRING", b"hunter2"),
                ("x-kde-passwordManagerHint", b"secret"),
            ],
            Mode::Normal,
        );
        std::thread::sleep(Duration::from_millis(300));
    }
    // A later copy is stored, so the daemon did look at the first one.
    let h = copy_text(&x, &d, "sentinel");
    assert_eq!(h.len(), 1, "{h:?}");
}

#[test]
fn t4_png_only_is_image() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let png = b"\x89PNG\r\n\x1a\nnot really a picture";
    let _o = own(&x, &[("image/png", png)], Mode::Normal);
    let h = wait_until("image entry", Duration::from_secs(10), || {
        Some(d.history()).filter(|h| !h.is_empty())
    });
    assert_eq!(h.len(), 1);
    assert_eq!(h[0]["kind"], "Image");
    let name = h[0]["content"].as_str().unwrap();
    assert!(!name.contains('/'), "history stores a file name: {name}");
    let path = image_path(&d, name);
    assert_eq!(std::fs::read(&path).unwrap(), png);
    assert_eq!(mode_of(&path), 0o600);
}

#[test]
fn t5_png_with_text_keeps_text() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let _o = own(
        &x,
        &[("image/png", b"\x89PNG..."), ("UTF8_STRING", b"cell A1")],
        Mode::Normal,
    );
    let h = d.wait_for("cell A1");
    assert_eq!(h.len(), 1);
    assert_eq!(h[0]["kind"], "Text");
    assert!(image_files(&d).is_empty());
}

#[test]
fn t6_uri_lists() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    {
        let _o = own(
            &x,
            &[("text/uri-list", b"file:///tmp/a.txt\r\n")],
            Mode::Normal,
        );
        let h = d.wait_for("file:///tmp/a.txt");
        assert_eq!(h[0]["kind"], "File");
    }
    let three = "file:///tmp/a\nfile:///tmp/b\nfile:///tmp/c";
    let _o = own(
        &x,
        &[("text/uri-list", three.replace('\n', "\r\n").as_bytes())],
        Mode::Normal,
    );
    let h = d.wait_for(three);
    assert_eq!(h[0]["kind"], "Files");
    assert_eq!(h.len(), 2);
}

#[test]
fn t7_copy_command_serves_entry() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    copy_text(&x, &d, "older");
    let h = copy_text(&x, &d, "newer");
    let older = h.iter().find(|e| e["content"] == "older").unwrap()["id"].clone();
    d.send(&format!("copy {older}")).unwrap();
    assert_eq!(d.history()[0]["id"], older, "copied entry moves to the top");

    let (ty, data) = request(&x, "TARGETS").expect("daemon answers TARGETS");
    assert_eq!(ty, "ATOM");
    let (conn, _) = x11rb::connect(Some(&x)).unwrap();
    let mut names: Vec<String> = data
        .chunks(4)
        .map(|c| {
            let a = u32::from_ne_bytes(c.try_into().unwrap());
            String::from_utf8(conn.get_atom_name(a).unwrap().reply().unwrap().name).unwrap()
        })
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "TARGETS",
            "UTF8_STRING",
            "text/plain",
            "text/plain;charset=utf-8"
        ]
    );
    assert_eq!(
        request(&x, "UTF8_STRING"),
        Some(("UTF8_STRING".into(), b"older".to_vec()))
    );
}

/// The daemon's capture limit on this X server (spec WP1).
fn limit(display: &str) -> usize {
    let (conn, _) = x11rb::connect(Some(display)).unwrap();
    (16 << 20).min(conn.maximum_request_bytes() - 1024)
}

#[test]
fn t8_over_limit_incr_is_skipped() {
    let Some((x, _g)) = display() else { return };
    // Refused from the announced size, and found out while receiving.
    for mode in [Mode::Incr, Mode::IncrNoSize] {
        let mut d = Daemon::start(&x);
        let big = vec![b'x'; 20 << 20];
        // The owner keeps sending after the skip: the daemon must take its remaining chunks,
        // or the next fetch's delete_property would pull one into the next copy.
        let o = own(&x, &[("UTF8_STRING", &big)], mode);
        wait_until("the skip log line", Duration::from_secs(10), || {
            d.log().contains("skipped: over").then_some(())
        });
        wait_until(
            "the daemon to take every chunk",
            Duration::from_secs(10),
            || o.sent_all.load(Ordering::SeqCst).then_some(()),
        );
        let h = copy_text(&x, &d, "small");
        assert_eq!(h.len(), 1, "only the small copy is stored");
        assert!(d.alive());
        let rss = d.rss_kb();
        eprintln!("daemon RSS after a 20 MiB copy: {rss} kB");
        assert!(rss < 20 * 1024, "daemon RSS {rss} kB");
        assert!(!d.log().contains("xxxx"), "no clipboard content in the log");
    }
}

#[test]
fn t8_over_limit_single_property_is_skipped() {
    let Some((x, _g)) = display() else { return };
    let mut d = Daemon::start(&x);
    let big = vec![b'y'; limit(&x) + 500];
    let _o = own(&x, &[("UTF8_STRING", &big)], Mode::Normal);
    wait_until("the skip log line", Duration::from_secs(10), || {
        d.log().contains("skipped: over").then_some(())
    });
    let h = copy_text(&x, &d, "small");
    assert_eq!(h.len(), 1, "only the small copy is stored");
    assert!(d.alive());
}

#[test]
fn t8_at_limit_is_stored() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let text = "z".repeat(limit(&x));
    let _o = own(&x, &[("UTF8_STRING", text.as_bytes())], Mode::Normal);
    let h = d.wait_for(&text);
    assert_eq!(h.len(), 1);
}

#[test]
fn t9_same_content_twice_is_one_newer_entry() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let first = copy_text(&x, &d, "again")[0]["time"].as_u64().unwrap();
    // `time` is in seconds.
    std::thread::sleep(Duration::from_millis(1100));
    let _o = own(&x, &[("UTF8_STRING", b"again")], Mode::Normal);
    let h = wait_until("a newer time", Duration::from_secs(10), || {
        let h = d.history();
        (h[0]["time"].as_u64().unwrap() > first).then_some(h)
    });
    assert_eq!(h.len(), 1);
}

#[test]
fn f13_primary_is_kept_when_clipboard_is_lost() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let h = copy_text(&x, &d, "for the terminal");
    d.send(&format!("copy {}", h[0]["id"])).unwrap();
    // Another app copies: CLIPBOARD moves on, PRIMARY (Shift+Insert in terminals) stays ours.
    let _o = own(&x, &[("UTF8_STRING", b"elsewhere")], Mode::Normal);
    d.wait_for("elsewhere");
    assert_eq!(
        request_from(&x, "PRIMARY", "UTF8_STRING"),
        Some(("UTF8_STRING".into(), b"for the terminal".to_vec()))
    );
}

#[test]
fn t10_late_answer_is_not_taken_for_the_next_copy() {
    let Some((x, _g)) = display() else { return };
    let d = Daemon::start(&x);
    let start = Instant::now();
    // Answers after the daemon's 2 s timeout, and offers only an image.
    let _late = own(
        &x,
        &[("image/png", b"\x89PNG late")],
        Mode::Delayed(Duration::from_millis(2750)),
    );
    // Let the daemon ask the late owner before the next copy replaces it.
    std::thread::sleep(Duration::from_millis(300));
    // The late answer arrives while the daemon waits for this owner's TARGETS; taken for
    // this copy's, it would make the daemon ask for an image and store nothing.
    let _o = own(
        &x,
        &[("UTF8_STRING", b"after the timeout")],
        Mode::Delayed(Duration::from_millis(1500)),
    );
    let h = d.wait_for("after the timeout");
    assert!(
        start.elapsed() >= Duration::from_secs(2),
        "the first fetch timed out"
    );
    assert_eq!(h.len(), 1, "{h:?}");
}

#[test]
fn t11_two_daemons_one_survives() {
    let Some((x, _g)) = display() else { return };
    let dir = temp_dir();
    let mut a = Daemon::spawn(&x, &dir, true);
    let mut b = Daemon::spawn(&x, &dir, false);
    wait_until("one daemon to exit", Duration::from_secs(10), || {
        (!a.alive() || !b.alive()).then_some(())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(a.alive() != b.alive(), "exactly one daemon runs");
    let live = if a.alive() { &mut a } else { &mut b };
    live.wait_ready();
    copy_text(&x, live, "one daemon");
    assert!(a.log().contains("already running"));
}

#[test]
fn t13_startup_removes_only_orphan_images() {
    let Some((x, _g)) = display() else { return };
    let image = r#"[{"id":1,"kind":"Image","content":"/old/place/kept.png","time":1}]"#;
    for (history, old_bad_copy, orphan_kept) in [
        // Old absolute path still counts as a reference; the orphan goes.
        (image, false, false),
        // A history.json.bad-* copy may refer to the "orphan": nothing is deleted.
        (image, true, true),
        // An entry could not be read: it may own the "orphan", so nothing is deleted, and
        // the file is copied aside before the next save drops that entry.
        (
            r#"[{"id":2,"kind":"Hologram","content":"orphan.png","time":2},
                {"id":1,"kind":"Image","content":"kept.png","time":1}]"#,
            false,
            true,
        ),
    ] {
        let dir = temp_dir();
        let images = dir.join("data/vclip/images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(dir.join("data/vclip/history.json"), history).unwrap();
        std::fs::write(images.join("kept.png"), b"\x89PNG kept").unwrap();
        std::fs::write(images.join("orphan.png"), b"\x89PNG orphan").unwrap();
        if old_bad_copy {
            std::fs::write(dir.join("data/vclip/history.json.bad-1"), "[]").unwrap();
        }
        let mut d = Daemon::spawn(&x, &dir, true);
        d.wait_ready();
        let bad_copies = std::fs::read_dir(d.data())
            .unwrap()
            .flatten()
            .filter(|f| {
                f.file_name()
                    .to_string_lossy()
                    .starts_with("history.json.bad-")
            })
            .count();
        assert_eq!(bad_copies > 0, orphan_kept, "{history}");
        assert!(images.join("kept.png").exists());
        assert_eq!(images.join("orphan.png").exists(), orphan_kept, "{history}");
        assert_eq!(mode_of(&images.join("kept.png")), 0o600);
        // The kept image is served back.
        d.send("copy 1").unwrap();
        assert_eq!(
            request(&x, "image/png").map(|(_, data)| data),
            Some(b"\x89PNG kept".to_vec())
        );
    }
}

#[test]
fn t14_status_and_doctor() {
    let Some((x, _g)) = display() else { return };
    let doctor = |dir: &Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_vclip"))
            .arg("doctor")
            .env_clear()
            .env("DISPLAY", &x)
            .envs(std::env::var_os("XAUTHORITY").map(|a| ("XAUTHORITY", a)))
            .env("HOME", dir.join("home"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_RUNTIME_DIR", dir.join("run"))
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    // No daemon: a failing check and exit status 1.
    let dir = temp_dir();
    let (code, out) = doctor(&dir);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("fail daemon not running"), "{out}");
    assert!(out.contains("ok   X display"), "{out}");
    std::fs::remove_dir_all(&dir).unwrap();

    let d = Daemon::start(&x);
    let status = d.send("status").unwrap();
    assert!(
        status == "uinput=ok caret=off\n" || status == "uinput=denied caret=off\n",
        "{status:?}"
    );
    let (_, out) = doctor(&d.dir);
    assert!(out.contains("ok   daemon running"), "{out}");
    assert!(
        out.contains("warn the daemon has no IBus connection"),
        "{out}"
    );
    for line in out.lines() {
        assert!(
            ["ok   ", "warn ", "fail "]
                .iter()
                .any(|p| line.starts_with(p)),
            "{line}"
        );
    }
}
