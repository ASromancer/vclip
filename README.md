# vclip

A Win+V-style clipboard history for GNOME on Wayland, written in Rust.

Press **Super+V** while typing: the history opens right at the text cursor, you pick an entry, and vclip
pastes it into the app. It keeps text, code,
links, colours, images and files, and it runs **outside gnome-shell**, so a big copy never makes the desktop
stutter (shell-extension clipboard managers do their work on the shell's UI thread).

<p>
  <img src="docs/screenshot.png" width="346" alt="vclip history">
  <img src="docs/settings.png" width="346" alt="vclip settings">
</p>

## Features

- History of the last 50 entries; pinned entries are kept forever.
- Types: text, code, links, colours (`#rrggbb`), PNG images, files.
- Opens at the text cursor, like Win+V (outside a text field: bottom centre, or a spot you choose).
- Search as you type, keyboard navigation, pin and delete.
- Auto-paste into the focused app: no portal, no consent dialog, no screen-sharing indicator.
- Stays out of the taskbar, dock and Alt+Tab; closes when you click elsewhere.
- Entries that password managers mark with `x-kde-passwordManagerHint` are never stored.
- History files are private to your user (`0700` directory, `0600` files).
- Imports an existing [Copyous](https://github.com/boerdereinar/copyous) history on first start.

## Requirements

- GNOME on Wayland with Xwayland (tested on GNOME 50, Ubuntu 26.04)
- IBus, for opening at the text cursor (GNOME uses it by default; without it the picker opens at the
  fallback spot)
- Rust stable (`cargo`)
- For auto-paste: write access to `/dev/uinput` (see below). Without it vclip still works, but only copies
  the entry; you press the paste key yourself.

### Access to /dev/uinput

`/dev/uinput` lets a program create virtual input devices, which is how vclip presses the paste key. Pick
one of these:

- **A udev rule for uinput only (recommended).** It gives the logged-in user access to `/dev/uinput` and
  nothing else:

  ```bash
  echo 'KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"' \
    | sudo tee /etc/udev/rules.d/60-vclip-uinput.rules
  sudo udevadm control --reload && sudo udevadm trigger --name-match=uinput
  ```

- **The `input` group** (`sudo usermod -aG input "$USER"`). Simpler, but much broader: members can also
  read every `/dev/input/event*` device, so any program you run could log keystrokes system-wide. The
  systemd user manager keeps its old groups until all your sessions end, so a reboot is the reliable way
  to apply it.

Either way, any program running as your user can then create virtual input devices too, not just vclip.

## Install

```bash
git clone https://github.com/ASromancer/vclip.git
cd vclip
./install.sh
```

The script:

- installs the binary with `cargo install` (to `~/.cargo/bin`, or `$CARGO_INSTALL_ROOT/bin` /
  `$CARGO_HOME/bin` when set);
- writes, enables and starts the `vclip.service` systemd user service (the clipboard watcher), pointing at
  that binary;
- binds **Super+V** to `vclip show`, removing GNOME's default Super+V (notification list);
- disables the Copyous extension if it is enabled, since both want Super+V.

### Uninstall

```bash
./install.sh --uninstall
```

This stops and removes the service and the binary, removes the "vclip clipboard" shortcut and gives
Super+V back to GNOME's notification list. Your history, images and settings stay in
`~/.local/share/vclip`; the script prints the command to delete them. If it disabled Copyous, re-enable
it with `gnome-extensions enable copyous@boerdereinar.dev`.

## Usage

| Key | Action |
|---|---|
| Super+V | open / close |
| type | search |
| ↑ / ↓ | move the selection |
| Enter / click | paste the entry |
| Ctrl+S / middle-click | pin / unpin |
| Delete | delete the entry (when the search box is empty) |
| Esc / click another window | close |

## Settings

The gear button opens the settings. Changes apply at once and are saved to
`~/.local/share/vclip/settings.json`.

| Setting | Default |
|---|---|
| Paste into the app after choosing (off: only copy) | on |
| Paste key: Shift+Insert, Ctrl+V, or Ctrl+Shift+V | Shift+Insert |
| Open at the text cursor | on |
| Otherwise open at: bottom right, bottom centre, or centre | bottom centre |
| Close when another window is focused | on |
| Show type and time on cards (off: compact cards) | on |

Shift+Insert works in GTK and Qt apps, browsers and terminals. Ctrl+V does not paste in most terminals.

## How it works

| Piece | What it does |
|---|---|
| `vclip daemon` | systemd user service. Watches `CLIPBOARD` through Xwayland (XFixes), stores the history in `~/.local/share/vclip/`, owns the clipboard again for the entry you pick, and tracks the text cursor. |
| `vclip show` | The picker window (egui). A second `vclip show` closes the open one, so one shortcut toggles it. |
| Auto-paste | After you pick an entry, the daemon presses the paste key on a kernel uinput virtual keyboard named "vclip auto-paste". |

Some design choices come from what GNOME's Wayland session allows:

- **Clipboard through Xwayland.** Mutter has no `wlr`/`ext-data-control` protocol, so a Wayland client
  that is not focused cannot read the clipboard. Mutter mirrors the clipboard to X11 selections in both
  directions, so an X11 client watching with XFixes sees every copy.
- **Picker as an X11 window.** A Wayland client can neither choose where its window opens (Mutter centres
  it) nor keep it out of the taskbar. As an X11 utility window with `_NET_WM_STATE_SKIP_TASKBAR`, the picker
  opens where vclip puts it and stays out of docks and Alt+Tab.
- **Text cursor from IBus.** Wayland does not tell other programs where the text cursor is, but GNOME
  Shell tells the input method, so it can place its candidate popup: it calls
  `org.freedesktop.IBus.InputContext.SetCursorLocation` on the IBus bus. The daemon watches those calls
  and remembers the cursor of the focused text field. Its match rules name only `SetCursorLocation`,
  `FocusIn`, `FocusOut` and `Destroy`, so no key press or text from the input method reaches vclip.
- **uinput for auto-paste.** The RemoteDesktop portal and Mutter's RemoteDesktop D-Bus API can press keys
  too, but GNOME then shows its screen-sharing indicator for at least 5 seconds on every paste.

## Icons and fonts

vclip draws with the Ubuntu Sans fonts and falls back to Noto Sans for letters Ubuntu Sans lacks (for
example Vietnamese). If the Copyous extension is installed (enabled or not), vclip loads its symbolic icons
at runtime; otherwise it uses the system Adwaita icons. No third-party artwork ships in this repository.

## Troubleshooting

Run `vclip doctor`. It checks the daemon, write access to `/dev/uinput`, the X connection, IBus,
`GTK_IM_MODULE`/`QT_IM_MODULE`, what Super+V runs, and the permissions of the data directory, and prints
one `ok`, `warn` or `fail` line for each. It reads no clipboard content. The picker also shows a line at
the top when the daemon is not running, and the settings page says so when the daemon cannot write
`/dev/uinput`.

### The picker opens at the fallback spot instead of the text cursor

GNOME on Wayland passes the text cursor to IBus itself. If `GTK_IM_MODULE=ibus` is set in your
environment (some `im-config` setups do this), GTK apps load IBus' own GTK module instead, which reports
the cursor relative to the window; vclip cannot place that and falls back to the spot set in Settings.
Check with `echo $GTK_IM_MODULE`. If it says `ibus`, find where it is set (`~/.profile`,
`~/.config/environment.d/`, `/etc/environment`, or `im-config`), remove it and log in again. GNOME on
Wayland does not need it.

## Known limits

- The text cursor is known only for apps that report it to the input method (tested with GTK and
  Chromium-based apps). Elsewhere the picker opens at the fallback spot.
- Opening at the text cursor assumes GNOME's default logical monitor layout. Apps that talk to IBus
  directly with window-relative coordinates (`GTK_IM_MODULE=ibus` on Wayland) are not handled.
- One work area is used for placement; on multi-monitor setups the picker opens relative to the combined
  work area that Mutter publishes.
- The uinput keyboard sends physical key codes, so with a non-QWERTY layout Ctrl+V may press another letter.
  Shift+Insert is layout-independent.
- Copies larger than 16 MiB (or Xwayland's maximum request size, if smaller) are not stored, so every
  stored entry can be pasted back (vclip sends without INCR).
- No link previews, syntax highlighting, tags or QR codes.

## Development

```bash
cargo test
cargo clippy --all-targets -- -D warnings
xvfb-run -a sh -c 'VCLIP_TEST_DISPLAY="$DISPLAY" cargo test'   # X11 integration tests, on Xvfb only
VCLIP_SCREENSHOT=out.png XDG_DATA_HOME=/tmp/demo cargo run --release -- show   # render and save a screenshot
```

## License

[MIT](LICENSE)
