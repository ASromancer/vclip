//! Where the text caret is, so the picker can open there like Win+V.
//!
//! Wayland gives no program the caret position, but the input method does get it: GNOME Shell
//! forwards it to IBus (`InputContext.SetCursorLocation`) so it can place candidate popups.
//! The daemon watches those calls on the IBus bus and remembers the caret of the focused input
//! context. Its match rules name only SetCursorLocation, FocusIn, FocusOut and Destroy, so no
//! key event or text ever reaches vclip. Without IBus, or outside a text field, there is none.

use futures_core::Stream;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use zbus::message::Type;

/// Caret rectangle `[x, y, w, h]`. `logical`: GNOME logical px (contexts of GNOME Shell, i.e.
/// Wayland apps); otherwise X11 root px (X11 apps talking to IBus themselves).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Caret {
    pub rect: [i32; 4],
    pub logical: bool,
}

static CARET: Mutex<Option<Caret>> = Mutex::new(None);
/// Connected to IBus with the match rules in place.
static TRACKING: AtomicBool = AtomicBool::new(false);

pub fn tracking() -> bool {
    TRACKING.load(Ordering::Relaxed)
}

pub fn current() -> Option<Caret> {
    *CARET.lock().unwrap()
}

/// Runs forever on its own thread; reconnects when IBus restarts.
pub fn watch() {
    let mut failing = false;
    let mut delay = 10;
    loop {
        let mut connected = false;
        let res = pollster::block_on(run(&mut connected));
        TRACKING.store(false, Ordering::Relaxed);
        if connected {
            // A new outage starts now: log it, and retry soon again.
            failing = false;
            delay = 10;
        }
        match res {
            // Log once per outage, not every retry (no IBus = a line every retry otherwise).
            Err(e) if !failing => eprintln!("caret tracking off: {e}"),
            _ => {}
        }
        failing = true;
        *CARET.lock().unwrap() = None;
        std::thread::sleep(Duration::from_secs(delay));
        // 10, 20, 40, 60, 60 ... s: a machine without IBus is not polled every 10 s forever.
        delay = (delay * 2).min(60);
    }
}

const BUS: &str = "org.freedesktop.DBus";
const IFACE: &str = "org.freedesktop.IBus.InputContext";
const MEMBERS: [&str; 4] = ["SetCursorLocation", "FocusIn", "FocusOut", "Destroy"];

/// Sets `connected` once the match rules are in place.
async fn run(connected: &mut bool) -> Result<(), Box<dyn std::error::Error>> {
    let out = std::process::Command::new("ibus").arg("address").output()?;
    let addr = String::from_utf8(out.stdout)?.trim().to_owned();
    if !addr.starts_with("unix:") {
        return Err("IBus is not running".into());
    }
    let conn = zbus::connection::Builder::address(addr.as_str())
        .build()
        .await?;
    let bus = |method: &'static str, arg: String| {
        let conn = &conn;
        async move {
            conn.call_method(
                Some(BUS),
                "/org/freedesktop/DBus",
                Some(BUS),
                method,
                &(arg,),
            )
            .await
        }
    };
    for m in MEMBERS {
        bus(
            "AddMatch",
            format!("type='method_call',interface='{IFACE}',member='{m}'"),
        )
        .await?;
    }
    *connected = true;
    TRACKING.store(true, Ordering::Relaxed);
    // GNOME Shell is the IBus panel; its input contexts report logical coordinates. At login
    // vclip can connect before the shell takes the name, so look again until it is known.
    let mut shell = String::new();
    let mut looked_up: Option<std::time::Instant> = None;
    let mut tracker = Tracker::default();
    let mut stream = zbus::MessageStream::from(&conn);
    while let Some(msg) = std::future::poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let msg = msg?;
        let h = msg.header();
        if h.message_type() != Type::MethodCall || h.interface().map(|i| i.as_str()) != Some(IFACE)
        {
            continue;
        }
        let (Some(path), Some(member)) = (h.path(), h.member()) else {
            continue;
        };
        let rect = if member.as_str() == "SetCursorLocation" {
            msg.body().deserialize::<(i32, i32, i32, i32)>().ok()
        } else {
            None
        };
        // At most one lookup per 5 s: without a panel every message would cost a bus call.
        if shell.is_empty() && looked_up.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            looked_up = Some(std::time::Instant::now());
            shell = bus("GetNameOwner", "org.freedesktop.IBus.Panel".into())
                .await
                .ok()
                .and_then(|m| m.body().deserialize().ok())
                .unwrap_or_default();
        }
        let logical = h.sender().is_some_and(|s| s.as_str() == shell);
        tracker.on_call(path.as_str(), member.as_str(), rect, logical);
        *CARET.lock().unwrap() = tracker.current.as_ref().map(|(_, c)| *c);
    }
    Err("IBus connection closed".into())
}

/// Daemon reply to the picker's `caret` command: `x y w h logical|x11`, or `none`.
pub fn reply(c: Option<Caret>) -> String {
    match c {
        Some(Caret {
            rect: [x, y, w, h],
            logical,
        }) => {
            format!(
                "{x} {y} {w} {h} {}\n",
                if logical { "logical" } else { "x11" }
            )
        }
        None => "none\n".into(),
    }
}

/// The caret reported since the latest focus change, with its input context.
#[derive(Default)]
struct Tracker {
    current: Option<(String, Caret)>,
}

impl Tracker {
    fn on_call(
        &mut self,
        path: &str,
        member: &str,
        rect: Option<(i32, i32, i32, i32)>,
        logical: bool,
    ) {
        let is_current = self.current.as_ref().is_some_and(|(p, _)| p == path);
        match (member, rect) {
            // A real caret makes its context the current one, even if its FocusIn came before
            // the daemon started. (0,0,0,0) comes with focus-out.
            ("SetCursorLocation", Some((x, y, w, h))) if (x, y, w, h) != (0, 0, 0, 0) => {
                self.current = Some((
                    path.to_owned(),
                    Caret {
                        rect: [x, y, w, h],
                        logical,
                    },
                ));
            }
            // GNOME Shell uses one context for every Wayland app: after a focus change the old
            // caret belongs to another window, so forget it until the new one is reported.
            ("FocusIn", _) => self.current = None,
            ("SetCursorLocation" | "FocusOut" | "Destroy", _) if is_current => self.current = None,
            _ => {}
        }
    }
}

#[test]
fn tracker_follows_focus() {
    let a = "/org/freedesktop/IBus/InputContext_2";
    let caret = |t: &Tracker| t.current.as_ref().map(|(_, c)| c.rect);
    let mut t = Tracker::default();
    t.on_call(a, "FocusIn", None, true);
    assert_eq!(caret(&t), None); // focused, caret not known yet
    t.on_call(a, "SetCursorLocation", Some((412, 849, 0, 18)), true);
    assert_eq!(caret(&t), Some([412, 849, 0, 18]));
    t.on_call("/other", "FocusOut", None, false); // another context's focus-out changes nothing
    assert_eq!(caret(&t), Some([412, 849, 0, 18]));
    t.on_call(a, "SetCursorLocation", Some((0, 0, 0, 0)), true);
    assert_eq!(caret(&t), None);
    // Focus moves to another app on the same (shell) context: the old caret is not reused.
    t.on_call(a, "SetCursorLocation", Some((10, 20, 0, 18)), true);
    t.on_call(a, "FocusOut", None, true);
    t.on_call(a, "FocusIn", None, true);
    assert_eq!(caret(&t), None);
    // A caret with no FocusIn seen (daemon started while typing) still counts.
    let mut t = Tracker::default();
    t.on_call(a, "SetCursorLocation", Some((5, 6, 0, 18)), true);
    assert_eq!(caret(&t), Some([5, 6, 0, 18]));
}
