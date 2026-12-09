//! Auto-paste: press the paste key (Shift+Insert by default) in the focused app.
//!
//! Wayland apps cannot inject keys into other windows. vclip creates a virtual keyboard with
//! the kernel's uinput (needs write access to /dev/uinput, e.g. membership of the `input`
//! group); GNOME treats it like a plugged-in keyboard. Mutter's RemoteDesktop API would also
//! work, but GNOME then shows its screen-sharing indicator for at least 5 s on every paste.
//! Shift+Insert pastes CLIPBOARD in GTK/Qt/browsers and PRIMARY in terminals; the daemon
//! sets both, so one key combo works everywhere.

use crate::store::PasteKey;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::time::Duration;

// linux/input-event-codes.h (evdev codes: physical keys, read through the active layout).
const KEY_LEFTCTRL: u16 = 29;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_V: u16 = 47;
const KEY_INSERT: u16 = 110;
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;

const _: () = assert!(std::mem::size_of::<libc::uinput_setup>() == 0x5c);

fn keys(k: PasteKey) -> &'static [u16] {
    match k {
        PasteKey::ShiftInsert => &[KEY_LEFTSHIFT, KEY_INSERT],
        PasteKey::CtrlV => &[KEY_LEFTCTRL, KEY_V],
        PasteKey::CtrlShiftV => &[KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_V],
    }
}

/// Created on the first paste and kept for the daemon's lifetime: a new input device takes
/// Mutter a moment to pick up, so recreating it per paste would drop the key presses.
static KEYBOARD: Mutex<Option<File>> = Mutex::new(None);

#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
)))]
fn create() -> Result<File, Box<dyn std::error::Error>> {
    Err("auto-paste is not supported on this CPU architecture".into())
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
))]
fn create() -> Result<File, Box<dyn std::error::Error>> {
    // linux/uinput.h ioctls (_IOW('U', 100/101, int), _IOW('U', 3, struct uinput_setup),
    // _IO('U', 1)) in the generic _IOC encoding. mips, powerpc, sparc, ... encode them
    // differently, so auto-paste is only built where these numbers are right.
    const UI_SET_EVBIT: libc::Ioctl = 0x4004_5564 as libc::Ioctl;
    const UI_SET_KEYBIT: libc::Ioctl = 0x4004_5565 as libc::Ioctl;
    const UI_DEV_SETUP: libc::Ioctl = 0x405c_5503 as libc::Ioctl;
    const UI_DEV_CREATE: libc::Ioctl = 0x5501 as libc::Ioctl;
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .map_err(|e| format!("auto-paste needs write access to /dev/uinput ({e}); see README"))?;
    let fd = f.as_raw_fd();
    // SAFETY: plain-data C struct; all-zero is valid.
    let mut setup: libc::uinput_setup = unsafe { std::mem::zeroed() };
    setup.id.bustype = 0x06; // BUS_VIRTUAL
    setup.id.version = 1;
    for (d, s) in setup.name.iter_mut().zip(b"vclip auto-paste") {
        *d = *s as libc::c_char;
    }
    let check = |r: libc::c_int| {
        if r == 0 {
            Ok(())
        } else {
            Err(format!(
                "uinput setup failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    };
    // SAFETY: ioctls on our own uinput fd. Integer arguments go through the variadic call as
    // `unsigned long`, the type the kernel reads them as.
    unsafe {
        check(libc::ioctl(fd, UI_SET_EVBIT, EV_KEY as libc::c_ulong))?;
        for k in [KEY_LEFTCTRL, KEY_LEFTSHIFT, KEY_V, KEY_INSERT] {
            check(libc::ioctl(fd, UI_SET_KEYBIT, k as libc::c_ulong))?;
        }
        check(libc::ioctl(fd, UI_DEV_SETUP, &setup))?;
        check(libc::ioctl(fd, UI_DEV_CREATE))?;
    }
    std::thread::sleep(Duration::from_millis(300));
    Ok(f)
}

fn event(f: &mut File, kind: u16, code: u16, value: i32) -> std::io::Result<()> {
    // SAFETY: plain-data C struct; a zero timestamp makes the kernel fill it in.
    let mut ev: libc::input_event = unsafe { std::mem::zeroed() };
    ev.type_ = kind;
    ev.code = code;
    ev.value = value;
    // SAFETY: reading the bytes of a fully initialised repr(C) struct.
    let bytes = unsafe {
        std::slice::from_raw_parts(
            (&ev as *const libc::input_event).cast::<u8>(),
            std::mem::size_of::<libc::input_event>(),
        )
    };
    f.write_all(bytes)
}

fn send_key(f: &mut File, code: u16, down: bool) -> std::io::Result<()> {
    event(f, EV_KEY, code, down as i32)?;
    event(f, EV_SYN, 0, 0)?;
    std::thread::sleep(Duration::from_millis(5));
    Ok(())
}

/// Whether auto-paste can press keys: the keyboard exists or /dev/uinput opens for writing.
/// A paste in progress (lock taken) counts as yes, so the picker never waits for it.
pub fn available() -> bool {
    let arch = cfg!(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    ));
    arch && (KEYBOARD.try_lock().map_or(true, |k| k.is_some())
        || std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/uinput")
            .is_ok())
}

pub fn press(key: PasteKey) -> Result<(), Box<dyn std::error::Error>> {
    let mut guard = KEYBOARD.lock().unwrap();
    if guard.is_none() {
        *guard = Some(create()?);
    }
    let f = guard.as_mut().unwrap();
    let ks = keys(key);
    let mut res = Ok(());
    for &k in ks {
        res = res.and(send_key(f, k, true));
    }
    // Release everything even after an error, or a modifier would stay held on this keyboard.
    for &k in ks.iter().rev() {
        res = res.and(send_key(f, k, false));
    }
    Ok(res?)
}
