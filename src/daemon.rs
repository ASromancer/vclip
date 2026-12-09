//! Background daemon: watches the clipboard through Xwayland, keeps the history,
//! serves the selected entry back to apps and auto-pastes it.
//!
//! Why Xwayland: GNOME's Mutter does not offer the wlr/ext data-control protocols,
//! so a normal Wayland client cannot read the clipboard while unfocused. Mutter does
//! mirror the Wayland clipboard to X11 selections, and an X11 client can watch those
//! with XFixes. Owning an X11 selection is mirrored back to Wayland apps the same way.

use crate::store::{self, Entry, Kind};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        UTF8_STRING,
        INCR,
        VCLIP_DATA,
        PNG: b"image/png",
        URI_LIST: b"text/uri-list",
        GNOME_FILES: b"x-special/gnome-copied-files",
        TEXT_PLAIN: b"text/plain",
        TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
        PASSWORD_HINT: b"x-kde-passwordManagerHint",
    }
}

struct Shared {
    conn: RustConnection,
    win: Window,
    atoms: Atoms,
    entries: Mutex<Vec<Entry>>,
    /// Largest clipboard payload stored, in bytes: what fits in one property on send, so every
    /// stored entry can be pasted back (no INCR on send).
    limit: usize,
    /// What we serve while we own CLIPBOARD/PRIMARY: (target, bytes).
    owned: Mutex<Vec<(Atom, Vec<u8>)>>,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Take the per-user daemon lock, held until the returned file is dropped (process exit).
/// `None` when another daemon holds it. A lock, unlike probing the socket, cannot race.
fn single_instance(path: &std::path::Path) -> std::io::Result<Option<std::fs::File>> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)?;
    // SAFETY: flock on a descriptor we own; no memory is passed.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(f));
    }
    let e = std::io::Error::last_os_error();
    if e.kind() == std::io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(e)
    }
}

pub fn run() -> Result<()> {
    let Some(_lock) = single_instance(&crate::socket_path("vclip.lock"))? else {
        eprintln!("vclip daemon already running");
        return Ok(());
    };
    let sock = crate::socket_path("vclip.sock");
    // We hold the lock, so a socket file left here belongs to a dead daemon.
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;

    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;
    let atoms = Atoms::new(&conn)?.reply()?;
    let win = conn.generate_id()?;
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
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )?;
    conn.xfixes_query_version(5, 0)?.reply()?;
    conn.xfixes_select_selection_input(
        win,
        atoms.CLIPBOARD,
        SelectionEventMask::SET_SELECTION_OWNER,
    )?;
    conn.flush()?;

    store::ensure_private_dirs();
    // Import Copyous only on the very first run: a history the user cleared must stay cleared.
    // Check before loading: a corrupt file gets moved aside by load_from and must not count as a first run.
    let first_run = !store::history_path().exists();
    let (mut entries, complete) =
        store::load_history(&store::history_path()).unwrap_or((Vec::new(), first_run));
    if first_run {
        entries = store::import_copyous();
        eprintln!("imported {} entries from Copyous", entries.len());
        store::save(&entries);
    }
    if !complete && store::history_path().exists() {
        // The skipped entries would be gone at the next save: keep the file as it is now.
        let bad = store::history_path().with_extension(format!("json.bad-{}", store::now()));
        match std::fs::copy(store::history_path(), &bad) {
            Ok(_) => eprintln!("history kept as {}", bad.display()),
            Err(e) => eprintln!("could not copy the history to {}: {e}", bad.display()),
        }
    }
    // Images of entries that were skipped, moved aside or not readable may still be wanted,
    // also by a history.json.bad-* copy: keep them all then.
    let delete = complete && !store::has_bad_history();
    if !delete {
        eprintln!("keeping unused images while the history is incomplete or a .bad copy exists");
    }
    store::tidy_images(&store::images_dir(), &entries, delete);

    let limit = (16 << 20).min(conn.maximum_request_bytes() - 1024);
    let sh = Arc::new(Shared {
        limit,
        conn,
        win,
        atoms,
        entries: Mutex::new(entries),
        owned: Mutex::new(Vec::new()),
    });

    std::thread::spawn(crate::caret::watch);
    let sh2 = sh.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // One thread per command: a paste (focus-return wait, first uinput setup) must not block pin/delete.
            let sh = sh2.clone();
            std::thread::spawn(move || {
                if let Err(e) = handle_client(&sh, stream) {
                    eprintln!("command failed: {e}");
                }
            });
        }
    });

    let mut pending = VecDeque::new();
    loop {
        let ev = match pending.pop_front() {
            Some(ev) => ev,
            None => sh.conn.wait_for_event()?,
        };
        match ev {
            Event::XfixesSelectionNotify(e) if e.owner != sh.win && e.owner != NONE => {
                if let Err(err) = capture(&sh, e.selection_timestamp, &mut pending) {
                    eprintln!("capture failed: {err}");
                }
            }
            Event::SelectionRequest(r) => serve(&sh, &r)?,
            Event::SelectionClear(c) if c.owner == sh.win => release_owned(&sh)?,
            _ => {}
        }
    }
}

/// Free the served content once another client owns both CLIPBOARD and PRIMARY. Losing only
/// one keeps it: Shift+Insert in a terminal still reads our PRIMARY after a copy elsewhere.
fn release_owned(sh: &Shared) -> Result<()> {
    // Held across the round trip: set_clipboard takes ownership under this lock, so a paste
    // racing with this check is either seen as ours or runs after the clear.
    let mut owned = sh.owned.lock().unwrap();
    let clip = sh.conn.get_selection_owner(sh.atoms.CLIPBOARD)?.reply()?;
    let primary = sh
        .conn
        .get_selection_owner(AtomEnum::PRIMARY.into())?
        .reply()?;
    if clip.owner != sh.win && primary.owner != sh.win {
        *owned = Vec::new();
    }
    Ok(())
}

/// Wait for an event matching `pred`, answering selection requests meanwhile and
/// queueing anything else for the main loop.
fn wait_for(
    sh: &Shared,
    pending: &mut VecDeque<Event>,
    pred: impl Fn(&Event) -> bool,
) -> Result<Option<Event>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match sh.conn.poll_for_event()? {
            Some(ev) if pred(&ev) => return Ok(Some(ev)),
            Some(Event::SelectionRequest(r)) => serve(sh, &r)?,
            Some(ev) => pending.push_back(ev),
            None if Instant::now() > deadline => return Ok(None),
            // Limitation: 5ms poll while a transfer is in flight; switch to poll(2) on the fd if it ever shows in a profile.
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Read CLIPBOARD converted to `target`, handling INCR transfers.
fn fetch(
    sh: &Shared,
    target: Atom,
    time: Timestamp,
    pending: &mut VecDeque<Event>,
) -> Result<Option<Vec<u8>>> {
    let (conn, a, win) = (&sh.conn, &sh.atoms, sh.win);
    conn.delete_property(win, a.VCLIP_DATA)?;
    conn.convert_selection(win, a.CLIPBOARD, target, a.VCLIP_DATA, time)?;
    conn.flush()?;
    let notify = wait_for(
        sh,
        pending,
        // `time` drops a late answer to an earlier fetch that timed out.
        |e| matches!(e, Event::SelectionNotify(n) if n.requestor == win && n.selection == a.CLIPBOARD && n.target == target && n.time == time),
    )?;
    let Some(Event::SelectionNotify(n)) = notify else {
        return Ok(None);
    };
    if n.property == NONE {
        return Ok(None);
    }
    // One 32-bit unit more than the limit: anything left over means too big.
    let reply = conn
        .get_property(
            true,
            win,
            a.VCLIP_DATA,
            AtomEnum::ANY,
            0,
            (sh.limit / 4 + 1) as u32,
        )?
        .reply()?;
    conn.flush()?;
    if reply.type_ != a.INCR {
        if reply.value.len() > sh.limit || reply.bytes_after > 0 {
            // Not deleted by get_property while bytes remain.
            conn.delete_property(win, a.VCLIP_DATA)?;
            conn.flush()?;
            eprintln!("skipped: over {} bytes", sh.limit);
            return Ok(None);
        }
        return Ok(Some(reply.value));
    }
    let mut buf = Vec::new();
    // Past the limit, keep taking (and dropping) chunks for up to 5 s, so the owner is not left
    // hanging and no late chunk lands in the next fetch. A transfer still running after that
    // can leak one chunk into the next fetch (accepted in the spec). The INCR value is a
    // lower bound.
    let mut discard_until = None;
    let over = |sh: &Shared| {
        eprintln!("skipped: over {} bytes", sh.limit);
        Some(Instant::now() + Duration::from_secs(5))
    };
    if reply
        .value32()
        .and_then(|mut v| v.next())
        .is_some_and(|n| n as usize > sh.limit)
    {
        discard_until = over(sh);
    }
    loop {
        let ev = wait_for(
            sh,
            pending,
            |e| matches!(e, Event::PropertyNotify(p) if p.window == win && p.atom == a.VCLIP_DATA && p.state == Property::NEW_VALUE),
        )?;
        if ev.is_none() {
            return Ok(None);
        }
        let chunk = conn
            .get_property(true, win, a.VCLIP_DATA, AtomEnum::ANY, 0, u32::MAX / 4)?
            .reply()?;
        conn.flush()?;
        if chunk.value.is_empty() {
            return Ok(discard_until.is_none().then_some(buf));
        }
        match discard_until {
            Some(t) if Instant::now() > t => return Ok(None),
            Some(_) => {}
            None => {
                buf.extend(chunk.value);
                if buf.len() > sh.limit {
                    buf = Vec::new();
                    discard_until = over(sh);
                }
            }
        }
    }
}

fn capture(sh: &Shared, time: Timestamp, pending: &mut VecDeque<Event>) -> Result<()> {
    let a = &sh.atoms;
    let Some(raw) = fetch(sh, a.TARGETS, time, pending)? else {
        return Ok(());
    };
    let targets: Vec<Atom> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    if targets.contains(&a.PASSWORD_HINT) {
        return Ok(()); // Password managers mark secrets; never store them.
    }
    let has = |t: Atom| targets.contains(&t);

    // Office apps offer a PNG rendering next to the text; keep the text then.
    let item = if has(a.PNG) && !has(a.UTF8_STRING) {
        fetch(sh, a.PNG, time, pending)?
            .filter(|d| !d.is_empty())
            .and_then(|png| {
                let name = store::image_name(&png);
                let path = store::images_dir().join(&name);
                if !path.exists() {
                    store::write_private(&path, &png).ok()?;
                }
                Some((Kind::Image, name))
            })
    } else {
        None
    };
    let item = match item {
        Some(i) => Some(i),
        None if has(a.URI_LIST) => fetch(sh, a.URI_LIST, time, pending)?.and_then(|d| {
            let uris: Vec<String> = String::from_utf8_lossy(&d)
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("file://"))
                .map(String::from)
                .collect();
            (!uris.is_empty()).then(|| {
                let joined = uris.join("\n");
                (store::classify_uris(&joined), joined)
            })
        }),
        None => None,
    };
    let item = match item {
        Some(i) => Some(i),
        None => {
            let target = [a.UTF8_STRING, a.TEXT_PLAIN_UTF8]
                .into_iter()
                .find(|t| has(*t));
            match target {
                Some(t) => fetch(sh, t, time, pending)?
                    .map(|d| String::from_utf8_lossy(&d).into_owned())
                    // Each invalid byte becomes 3 bytes of U+FFFD: check the limit again.
                    .filter(|s| !s.trim().is_empty() && s.len() <= sh.limit)
                    .map(|s| (store::classify_text(&s), s)),
                None => None,
            }
        }
    };
    if let Some((kind, content)) = item {
        let mut entries = sh.entries.lock().unwrap();
        store::add(&mut entries, kind, content);
        store::save(&entries);
    }
    Ok(())
}

fn serve(sh: &Shared, r: &SelectionRequestEvent) -> Result<()> {
    let (conn, a) = (&sh.conn, &sh.atoms);
    let prop = if r.property == NONE {
        r.target
    } else {
        r.property
    };
    let owned = sh.owned.lock().unwrap();
    let ok = if owned.is_empty() {
        false
    } else if r.target == a.TARGETS {
        let mut t = vec![a.TARGETS];
        t.extend(owned.iter().map(|(atom, _)| *atom));
        conn.change_property32(PropMode::REPLACE, r.requestor, prop, AtomEnum::ATOM, &t)
            .is_ok()
    } else if let Some((atom, data)) = owned.iter().find(|(atom, _)| *atom == r.target) {
        // No INCR on send: capture stores nothing larger than `limit`, which fits one request.
        conn.change_property8(PropMode::REPLACE, r.requestor, prop, *atom, data)
            .is_ok()
    } else {
        false
    };
    let ev = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: r.time,
        requestor: r.requestor,
        selection: r.selection,
        target: r.target,
        property: if ok { prop } else { NONE },
    };
    conn.send_event(false, r.requestor, EventMask::NO_EVENT, ev)?;
    conn.flush()?;
    Ok(())
}

/// Take ownership of CLIPBOARD and PRIMARY with this entry's content.
fn set_clipboard(sh: &Shared, e: &Entry) -> Result<()> {
    let a = &sh.atoms;
    let targets = match e.kind {
        Kind::Image => {
            let path = store::image_path(&e.content).ok_or("image entry without a file name")?;
            vec![(a.PNG, std::fs::read(path)?)]
        }
        Kind::File | Kind::Files => {
            let paths: Vec<String> = e.content.lines().map(store::uri_to_path).collect();
            vec![
                (a.GNOME_FILES, format!("copy\n{}", e.content).into_bytes()),
                (a.URI_LIST, e.content.replace('\n', "\r\n").into_bytes()),
                (a.UTF8_STRING, paths.join("\n").into_bytes()),
            ]
        }
        _ => {
            let t = e.content.as_bytes().to_vec();
            vec![
                (a.UTF8_STRING, t.clone()),
                (a.TEXT_PLAIN_UTF8, t.clone()),
                (a.TEXT_PLAIN, t),
            ]
        }
    };
    // Lock held until the server has the requests, see release_owned.
    let mut owned = sh.owned.lock().unwrap();
    *owned = targets;
    sh.conn
        .set_selection_owner(sh.win, a.CLIPBOARD, CURRENT_TIME)?;
    sh.conn
        .set_selection_owner(sh.win, AtomEnum::PRIMARY.into(), CURRENT_TIME)?;
    sh.conn.flush()?;
    Ok(())
}

/// Commands from the UI, one per connection: `paste ID`, `copy ID`, `pin ID`, `delete ID`, `clear`,
/// `caret`, answered with `x y w h logical|x11` or `none`, and `status`, answered with
/// `uinput=ok|denied caret=on|off`.
fn handle_client(sh: &Shared, mut stream: UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    if line.trim() == "caret" {
        let reply = crate::caret::reply(crate::caret::current());
        stream.write_all(reply.as_bytes())?;
        return Ok(());
    }
    if line.trim() == "status" {
        let reply = format!(
            "uinput={} caret={}\n",
            if crate::paste::available() {
                "ok"
            } else {
                "denied"
            },
            if crate::caret::tracking() {
                "on"
            } else {
                "off"
            }
        );
        stream.write_all(reply.as_bytes())?;
        return Ok(());
    }
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    let id: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut entries = sh.entries.lock().unwrap();
    match cmd {
        "paste" | "copy" => {
            let Some(e) = entries.iter().find(|e| e.id == id).cloned() else {
                return Ok(());
            };
            drop(entries);
            // Own the clipboard first: if that fails (image file gone) the history is left as is.
            set_clipboard(sh, &e)?;
            let mut entries = sh.entries.lock().unwrap();
            store::bump(&mut entries, id);
            store::save(&entries);
            drop(entries);
            if cmd == "paste" {
                // Let the picker window close and focus return to the previous app.
                std::thread::sleep(Duration::from_millis(150));
                crate::paste::press(store::Settings::load().paste_key)?;
            }
            return Ok(());
        }
        "pin" => store::toggle_pin(&mut entries, id),
        "delete" => store::delete(&mut entries, id),
        "clear" => store::clear(&mut entries),
        _ => return Err(format!("unknown command {cmd:?}").into()),
    }
    store::save(&entries);
    Ok(())
}

#[test]
fn second_daemon_does_not_get_the_lock() {
    let dir = std::env::temp_dir().join(format!("vclip-lock-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("vclip.lock");
    let first = single_instance(&path).unwrap();
    assert!(first.is_some(), "free lock is taken");
    assert!(
        single_instance(&path).unwrap().is_none(),
        "held lock is refused"
    );
    drop(first);
    assert!(
        single_instance(&path).unwrap().is_some(),
        "released lock is taken again"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
