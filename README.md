# vclip

A clipboard history for GNOME on Wayland, written in Rust. It looks and behaves like a compact
Windows Win+V panel and mirrors a vertical [Copyous](https://github.com/boerdereinar/copyous) setup,
but runs **outside gnome-shell**. Copyous is a shell extension, so syntax highlighting, link previews and
thumbnails run on the shell's single UI thread, and the whole desktop stutters while they work. vclip does
that work in its own processes.

![vclip](docs/screenshot.png)

## How it works

| Piece | What it does |
|---|---|
| `vclip daemon` | systemd user service. Watches `CLIPBOARD` through Xwayland (XFixes), stores history in `~/.local/share/vclip/history.json` (50 entries, pinned entries kept), and serves the chosen entry back. |
| `vclip show` | The picker window (egui). Bound to Super+V; press again to close (toggle). |
| Auto-paste | After you pick an entry, the daemon presses Shift+Insert through the xdg-desktop-portal RemoteDesktop API. |

Why Xwayland: Mutter has no `wlr`/`ext-data-control` protocol, so an unfocused Wayland client cannot read
the clipboard. Mutter does mirror the Wayland clipboard to X11 selections (in both directions), so an X11
client watching with XFixes sees every copy.

Supported types: text, code, links, colors (`#rrggbb`), images (PNG), files. Entries that password managers
mark with `x-kde-passwordManagerHint` are never stored. On first start vclip imports an existing Copyous
JSON history.

## Install

Needs Rust (stable), GNOME on Wayland with Xwayland, and xdg-desktop-portal-gnome.

```bash
./install.sh
```

The script:
- installs the binary to `~/.cargo/bin/vclip`
- enables the `vclip.service` user service
- binds Super+V
- disables the Copyous extension if it is enabled, since both want Super+V

The first auto-paste shows GNOME's "Allow remote interaction" dialog once. Click Allow; the grant is saved
as a restore token in `~/.local/share/vclip/portal-token`.

## Keys

| Key | Action |
|---|---|
| Super+V | open / close |
| type | search |
| ↑ / ↓ | move selection |
| Enter / click | paste |
| Ctrl+S / middle-click | pin / unpin |
| Delete | delete entry |
| Esc / focus elsewhere | close |

## Icons

When the Copyous extension is installed (enabled or not), vclip loads its symbolic icons at runtime so the
cards look identical. Otherwise it falls back to the system Adwaita icons. No third-party artwork ships in
this repository.

## Known limits

- The window opens centred (Mutter `center-new-windows`), not at the pointer: Wayland clients cannot
  position their own windows.
- No link previews, syntax highlighting, tags, or QR codes. These were the expensive parts.
- Payloads above Xwayland's maximum request size (~16 MB) are not served back (no INCR on send).

## License

MIT
