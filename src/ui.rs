//! The picker window: a compact vertical card list modelled on a vertical Copyous layout
//! (vertical, 330 px cards, 84 px tall, dark default theme, Win+V-like header).

use crate::store::{self, Entry, Kind, PasteKey, Position, Settings};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Key, Margin,
    Modifiers, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// Geometry (logical px) from the Copyous settings + local CSS override.
const ITEM_W: f32 = 330.0;
const ITEM_H: f32 = 84.0;
/// Card height without the type/time line (Settings::show_header off).
const ITEM_H_COMPACT: f32 = 62.0;
const LIST_MARGIN: f32 = 8.0;
const WIN_W: f32 = ITEM_W + 2.0 * LIST_MARGIN;
const WIN_H: f32 = 440.0;

// Copyous "default" dark theme, resolved from its st-mix/st-lighten expressions.
const BG: Color32 = Color32::from_rgb(0x36, 0x36, 0x3a);
const CARD: Color32 = Color32::from_rgb(0x43, 0x43, 0x48);
const CARD_HOVER: Color32 = Color32::from_rgb(0x4d, 0x4d, 0x52);
const CARD_SELECTED: Color32 = Color32::from_rgb(0x59, 0x59, 0x5f);
const SEARCH_BG: Color32 = Color32::from_rgb(0x4b, 0x4b, 0x50);
const PREVIEW_BG: Color32 = Color32::from_rgb(0x3c, 0x3c, 0x41);
const FG: Color32 = Color32::WHITE;
const FG_DIM: Color32 = Color32::from_rgba_premultiplied(178, 178, 178, 178);
const FG_FAINT: Color32 = Color32::from_rgba_premultiplied(128, 128, 128, 128);
// st-mix(accent, white, 60%) at 80% for the selected card ring; GNOME accent 'purple' = #9141ac.
const RING: Color32 = Color32::from_rgba_premultiplied(169, 143, 178, 204);

// 11pt shell font = 14.67 px; body 0.9em, title 0.8em, time 0.75em.
const BODY: f32 = 13.2;
const TITLE: f32 = 11.7;
const TIME: f32 = 11.0;

/// The toggle socket. `vclip show` binds `vclip-ui.sock`; a second `vclip show` finds it taken
/// and asks the owner to close. `OPEN`: this process is the picker that still owns the path.
static OPEN: AtomicBool = AtomicBool::new(false);
/// The picker's egui context, once its window exists.
static CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
/// (device, inode) of the socket file this process bound, so it never unlinks a newer one.
static SOCK_ID: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();

fn sock_id(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Unlink `path` only if it is still the socket this process bound.
fn release(path: &std::path::Path) {
    if SOCK_ID.get().is_some_and(|id| sock_id(path) == Some(*id)) {
        let _ = std::fs::remove_file(path);
    }
}

/// Close the picker; returns whether it was still open. The socket goes away at once, not
/// when the process exits: GL teardown takes a moment, and a Super+V in that window must open
/// a new picker instead of "closing" this one again.
fn close() -> bool {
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
fn ask_close(sock: &std::path::Path) -> Option<bool> {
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
fn acquire(sock: &std::path::Path) -> std::io::Result<Option<UnixListener>> {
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

pub fn toggle() -> Result<(), Box<dyn std::error::Error>> {
    let sock = crate::socket_path("vclip-ui.sock");
    let Some(listener) = acquire(&sock)? else {
        return Ok(());
    };
    if let Some(id) = sock_id(&sock) {
        let _ = SOCK_ID.set(id);
    }
    OPEN.store(true, Ordering::SeqCst);
    let work_area = x11::work_area();
    if work_area.is_some() {
        // SAFETY: no other thread exists yet (the listener below is spawned after this).
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
    }
    // Listen at once, not after GL init: a live picker must always answer quickly, or the next
    // run would take it for a stale path and open a second picker.
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let was_open = close();
            let _ = s.write_all(if was_open { b"closed\n" } else { b"closing\n" });
        }
    });

    // The picker runs as an X11 client (Xwayland): on Wayland a client can neither place its
    // window (Mutter centres it) nor keep it out of the taskbar/dock.
    let size = Vec2::new(WIN_W, WIN_H);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Clipboard")
        .with_app_id("vclip")
        .with_inner_size(size)
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_window_type(egui::X11WindowType::Utility);
    if let Some((area, scale)) = work_area {
        let s = Settings::load();
        let pos = match s.at_caret.then(|| caret(scale)).flatten() {
            Some(c) => at_caret(c, area, size),
            None => place(s.position, area, size),
        };
        viewport = viewport.with_position(pos);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let res = eframe::run_native(
        "vclip",
        options,
        Box::new(move |cc| {
            let _ = CTX.set(cc.egui_ctx.clone());
            // Closed while the window was being created (`close` had no context to tell).
            if !OPEN.load(Ordering::SeqCst) {
                cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            // eframe maps the window after the first frame, so this still counts as initial state.
            if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(cc) {
                x11::init(h.as_raw());
            }
            setup_style(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            load_icons(&cc.egui_ctx);
            Ok(Box::new(Picker::new()))
        }),
    );
    if OPEN.swap(false, Ordering::SeqCst) {
        release(&sock);
    }
    res.map_err(|e| e.to_string().into())
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    // Ubuntu Sans lacks 86 Vietnamese letters (ẻ, ỗ, ...); Noto right after it fills them in,
    // like fontconfig fallback does for the shell. (slot = position in the family list)
    for (name, path, family, slot) in [
        (
            "ubuntu-sans",
            "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
            FontFamily::Proportional,
            0,
        ),
        (
            "ubuntu-sans-mono",
            "/usr/share/fonts/truetype/ubuntu/UbuntuSansMono[wght].ttf",
            FontFamily::Monospace,
            0,
        ),
        (
            "noto-sans",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            FontFamily::Proportional,
            1,
        ),
        (
            "noto-sans-mono",
            "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
            FontFamily::Monospace,
            1,
        ),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            // System fonts first; egui's bundled fonts stay as fallback for the icon glyphs.
            let list = fonts.families.entry(family).or_default();
            list.insert(slot.min(list.len()), name.into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(egui::Visuals::dark());
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(4.0, 4.0);
        s.visuals.selection.bg_fill = Color32::from_rgba_premultiplied(65, 29, 77, 77);
        s.visuals.selection.stroke = Stroke::new(1.0, FG);
        s.visuals.extreme_bg_color = SEARCH_BG;
        s.visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
        s.visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
        s.visuals.widgets.active.corner_radius = CornerRadius::same(6);
    });
}

struct Picker {
    entries: Vec<Entry>,
    search: String,
    pinned_only: bool,
    selected: usize,
    scroll_to_selected: bool,
    had_focus: bool,
    settings: Settings,
    show_settings: bool,
}

impl Picker {
    fn new() -> Self {
        Self {
            entries: store::load(),
            search: String::new(),
            pinned_only: false,
            selected: 0,
            scroll_to_selected: false,
            had_focus: false,
            settings: Settings::load(),
            show_settings: false,
        }
    }

    fn visible(&self) -> Vec<usize> {
        let q = self.search.to_lowercase();
        (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (!self.pinned_only || e.pinned)
                    && (q.is_empty()
                        || (e.kind != Kind::Image && e.content.to_lowercase().contains(&q)))
            })
            .collect()
    }

    fn act(&mut self, act: Action) {
        match act {
            Action::Paste(id) => {
                let cmd = if self.settings.auto_paste {
                    "paste"
                } else {
                    "copy"
                };
                send(&format!("{cmd} {id}"));
                close();
            }
            Action::Pin(id) => {
                send(&format!("pin {id}"));
                store::toggle_pin(&mut self.entries, id);
            }
            Action::Delete(id) => {
                send(&format!("delete {id}"));
                self.entries.retain(|e| e.id != id);
            }
            Action::Clear => {
                send("clear");
                self.entries.retain(|e| e.pinned);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Action {
    Paste(u64),
    Pin(u64),
    Delete(u64),
    Clear,
}

fn send(cmd: &str) {
    match UnixStream::connect(crate::socket_path("vclip.sock")) {
        Ok(mut s) => {
            let _ = writeln!(s, "{cmd}");
        }
        Err(e) => eprintln!("vclip daemon not running: {e}"),
    }
}

impl eframe::App for Picker {
    /// Runs every pass, also while the window is hidden: a close from the window manager
    /// (Alt+F4) must give up the socket at once too.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) {
            close();
        }
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        screenshot_for_docs(&ctx);

        // Close on Escape or when focus moves elsewhere (Copyous hides on focus loss).
        let (focused, t) = ctx.input(|i| (i.focused, i.time));
        if focused {
            self.had_focus = true;
        } else if t < 1.0 {
            // First second: claim focus instead of treating its absence as "clicked elsewhere".
            // GNOME's shortcut launcher passes no activation token, so Mutter's focus-stealing
            // prevention sometimes maps the picker without focus, and a previous picker that
            // unmaps just after this one appeared hands focus back to the app below. Ask for
            // it like a dock does.
            x11::activate();
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        } else if self.had_focus && self.settings.close_on_focus_loss {
            close();
        }
        // Esc leaves the settings page first, then closes.
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            if self.show_settings {
                self.show_settings = false;
            } else {
                close();
            }
        }

        let visible = self.visible();
        if self.selected >= visible.len() {
            self.selected = visible.len().saturating_sub(1);
        }
        let sel_id = visible.get(self.selected).map(|&i| self.entries[i].id);

        // Keyboard navigation, taken before the search box can see the keys.
        let mut action = None;
        ctx.input_mut(|i| {
            if self.show_settings {
                return;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowDown) && self.selected + 1 < visible.len() {
                self.selected += 1;
                self.scroll_to_selected = true;
            }
            if i.consume_key(Modifiers::NONE, Key::ArrowUp) && self.selected > 0 {
                self.selected -= 1;
                self.scroll_to_selected = true;
            }
            if let Some(id) = sel_id {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    action = Some(Action::Paste(id));
                }
                // Delete edits the search text while there is any; only an empty search deletes entries.
                if self.search.is_empty() && i.consume_key(Modifiers::NONE, Key::Delete) {
                    action = Some(Action::Delete(id));
                }
                if i.consume_key(Modifiers::COMMAND, Key::S) {
                    action = Some(Action::Pin(id));
                }
            }
        });

        // Dialog background: rounded, with Copyous' faint 1px outline.
        let full = ui.max_rect();
        ui.painter().rect(
            full,
            10.0,
            BG,
            Stroke::new(1.0, Color32::from_white_alpha(20)),
            egui::StrokeKind::Inside,
        );
        {
            // Header: search + pinned filter + clear all.
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 8,
                    right: 8,
                    top: 8,
                    bottom: 8,
                })
                .show(ui, |ui| {
                    let row = Vec2::new(ui.available_width(), 28.0);
                    ui.allocate_ui_with_layout(
                        row,
                        egui::Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let btn = Vec2::splat(24.0);
                            let clear = ui
                                .add(
                                    egui::Button::new(icon("user-trash", 12.0, FG))
                                        .min_size(btn)
                                        .corner_radius(6),
                                )
                                .on_hover_text("Clear all (keeps pinned)");
                            if clear.clicked() {
                                action = Some(Action::Clear);
                            }
                            let gear = ui
                                .add(
                                    egui::Button::new(icon("settings", 12.0, FG))
                                        .min_size(btn)
                                        .selected(self.show_settings)
                                        .corner_radius(6),
                                )
                                .on_hover_text("Settings");
                            if gear.clicked() {
                                self.show_settings = !self.show_settings;
                            }
                            let pin = ui
                                .add(
                                    egui::Button::new(icon("pin", 12.0, FG))
                                        .min_size(btn)
                                        .selected(self.pinned_only)
                                        .corner_radius(6),
                                )
                                .on_hover_text("Show pinned only");
                            if pin.clicked() {
                                self.pinned_only = !self.pinned_only;
                                self.selected = 0;
                            }
                            // Search box fills the rest: icon + frameless text field on the search background.
                            let search_w = ui.available_width();
                            let r = egui::Frame::new()
                                .fill(SEARCH_BG)
                                .corner_radius(6)
                                .inner_margin(Margin {
                                    left: 8,
                                    right: 4,
                                    top: 4,
                                    bottom: 4,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(search_w - 12.0);
                                    ui.with_layout(
                                        egui::Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.add(icon("system-search", 12.0, FG_DIM));
                                            let w = ui.available_width();
                                            ui.add(
                                                egui::TextEdit::singleline(&mut self.search)
                                                    .hint_text(
                                                        RichText::new("Search").color(FG_FAINT),
                                                    )
                                                    .font(FontId::proportional(BODY))
                                                    .frame(egui::Frame::NONE)
                                                    .desired_width(w),
                                            )
                                        },
                                    )
                                    .inner
                                })
                                .inner;
                            if !r.has_focus() && !self.show_settings {
                                r.request_focus();
                            }
                            if r.changed() {
                                self.selected = 0;
                            }
                        },
                    );
                });

            if self.show_settings {
                settings_page(ui, &mut self.settings);
            } else {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink([false, false])
                    // Keep the list clear of the rounded bottom corners, or a card cut at the
                    // window edge pokes out of them.
                    .max_height(ui.available_height() - LIST_MARGIN)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(Margin {
                                left: 8,
                                right: 8,
                                top: 0,
                                bottom: 8,
                            })
                            .show(ui, |ui| {
                                if visible.is_empty() {
                                    empty_state(ui, !self.search.is_empty() || self.pinned_only);
                                }
                                let now = store::now();
                                let header = self.settings.show_header;
                                for (pos, &i) in visible.iter().enumerate() {
                                    let e = &self.entries[i];
                                    let is_sel = pos == self.selected;
                                    let scroll = is_sel && self.scroll_to_selected;
                                    if let Some(a) = card(ui, e, is_sel, now, scroll, header) {
                                        action = Some(a);
                                    }
                                }
                                self.scroll_to_selected = false;
                            });
                    });
            }
        }

        if let Some(a) = action {
            self.act(a);
        }
    }
}

/// Behaviour switches; every change is saved at once (the daemon reads the paste key per paste).
fn settings_page(ui: &mut egui::Ui, s: &mut Settings) {
    let before = s.clone();
    egui::Frame::new()
        .inner_margin(Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let text = |t: &str| RichText::new(t).size(BODY).color(FG);
            let note = |t: &str| RichText::new(t).size(TIME).color(FG_DIM);
            ui.checkbox(&mut s.auto_paste, text("Paste into the app after choosing"));
            ui.add_enabled_ui(s.auto_paste, |ui| {
                ui.indent("key", |ui| {
                    ui.label(note("Paste key"));
                    for (k, label) in [
                        (PasteKey::ShiftInsert, "Shift+Insert (apps and terminals)"),
                        (PasteKey::CtrlV, "Ctrl+V"),
                        (PasteKey::CtrlShiftV, "Ctrl+Shift+V (terminals)"),
                    ] {
                        ui.radio_value(&mut s.paste_key, k, text(label));
                    }
                });
            });
            ui.add_space(4.0);
            ui.checkbox(&mut s.at_caret, text("Open at the text cursor"));
            ui.label(note(if s.at_caret {
                "Outside a text field, open at"
            } else {
                "Open at"
            }));
            ui.horizontal(|ui| {
                for (p, label) in [
                    (Position::BottomRight, "Bottom right"),
                    (Position::BottomCenter, "Bottom centre"),
                    (Position::Center, "Centre"),
                ] {
                    ui.radio_value(&mut s.position, p, text(label));
                }
            });
            ui.checkbox(
                &mut s.close_on_focus_loss,
                text("Close when another window is focused"),
            );
            ui.checkbox(&mut s.show_header, text("Show type and time on cards"));
        });
    if *s != before {
        s.save();
    }
}

/// The text caret in logical px, from the daemon's IBus watcher (`None` outside a text field).
fn caret(scale: f32) -> Option<Rect> {
    use std::io::{BufRead, BufReader};
    let mut s = UnixStream::connect(crate::socket_path("vclip.sock")).ok()?;
    s.set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .ok()?;
    s.write_all(b"caret\n").ok()?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).ok()?;
    parse_caret(&line, scale)
}

/// Parse the daemon's `caret` reply; X11 root px are divided by `scale`.
fn parse_caret(line: &str, scale: f32) -> Option<Rect> {
    let f: Vec<&str> = line.split_whitespace().collect();
    let [x, y, w, h] = [f.first()?, f.get(1)?, f.get(2)?, f.get(3)?].map(|v| v.parse::<f32>().ok());
    let div = match *f.get(4)? {
        "logical" => 1.0,
        "x11" => scale,
        _ => return None,
    };
    Some(Rect::from_min_size(
        Pos2::new(x? / div, y? / div),
        Vec2::new(w? / div, h? / div),
    ))
}

#[test]
fn parse_caret_reply() {
    use crate::caret::{Caret, reply};
    let r = |c| parse_caret(&reply(c), 2.0);
    assert_eq!(r(None), None);
    let logical = Caret {
        rect: [10, 20, 0, 18],
        logical: true,
    };
    assert_eq!(
        r(Some(logical)),
        Some(Rect::from_min_size(
            Pos2::new(10.0, 20.0),
            Vec2::new(0.0, 18.0)
        ))
    );
    let x11 = Caret {
        rect: [10, 20, 0, 18],
        logical: false,
    };
    assert_eq!(
        r(Some(x11)),
        Some(Rect::from_min_size(
            Pos2::new(5.0, 10.0),
            Vec2::new(0.0, 9.0)
        ))
    );
    assert_eq!(parse_caret("1 2 3", 2.0), None);
}

/// Window top-left just below the caret line, or above it when there is more room there, kept
/// inside the work area, like Win+V.
fn at_caret(c: Rect, area: Rect, size: Vec2) -> Pos2 {
    let (m, gap) = (8.0, 4.0);
    let below = area.max.y - m - (c.max.y + gap);
    let above = (c.min.y - gap) - (area.min.y + m);
    let y = if below >= size.y || below >= above {
        c.max.y + gap
    } else {
        c.min.y - gap - size.y
    };
    let clamp = |v: f32, lo: f32, hi: f32| v.min(hi).max(lo);
    Pos2::new(
        clamp(c.min.x, area.min.x + m, area.max.x - size.x - m),
        clamp(y, area.min.y + m, area.max.y - size.y - m),
    )
}

#[test]
fn at_caret_below_or_above() {
    let a = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
    let z = Vec2::new(300.0, 400.0);
    let caret = |x, y| Rect::from_min_size(Pos2::new(x, y), Vec2::new(0.0, 18.0));
    assert_eq!(at_caret(caret(100.0, 100.0), a, z), Pos2::new(100.0, 122.0));
    // Near the bottom: above the line.
    assert_eq!(at_caret(caret(100.0, 700.0), a, z), Pos2::new(100.0, 296.0));
    // Near the right edge: shifted left.
    assert_eq!(at_caret(caret(950.0, 100.0), a, z), Pos2::new(692.0, 122.0));
}

/// Window top-left (logical px) for `position` inside the work area.
fn place(position: Position, area: Rect, size: Vec2) -> Pos2 {
    let m = 12.0;
    let bottom = area.max.y - size.y - m;
    let centre_x = area.center().x - size.x / 2.0;
    match position {
        Position::BottomRight => Pos2::new(area.max.x - size.x - m, bottom),
        Position::BottomCenter => Pos2::new(centre_x, bottom),
        Position::Center => area.center() - size / 2.0,
    }
}

#[test]
fn place_in_work_area() {
    let a = Rect::from_min_size(Pos2::new(0.0, 32.0), Vec2::new(1000.0, 768.0));
    let z = Vec2::new(300.0, 400.0);
    assert_eq!(place(Position::BottomRight, a, z), Pos2::new(688.0, 388.0));
    assert_eq!(place(Position::BottomCenter, a, z), Pos2::new(350.0, 388.0));
    assert_eq!(place(Position::Center, a, z), Pos2::new(350.0, 216.0));
}

/// The X11 side of the picker window, through Xwayland.
mod x11 {
    use eframe::egui::{Pos2, Rect, Vec2};
    use raw_window_handle::RawWindowHandle;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    /// `_NET_WORKAREA` (screen minus top bar and panels) in logical px, using the Xft.dpi scale
    /// winit also uses. Without Xft.dpi winit guesses the scale from RandR, so this returns `None`
    /// and the picker stays on Wayland. Limitation: one work area for all monitors (Mutter
    /// publishes the union).
    pub fn work_area() -> Option<(Rect, f32)> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots[screen].root;
        let atom = |name: &str| {
            Some(
                conn.intern_atom(false, name.as_bytes())
                    .ok()?
                    .reply()
                    .ok()?
                    .atom,
            )
        };
        let wa = conn
            .get_property(
                false,
                root,
                atom("_NET_WORKAREA")?,
                AtomEnum::CARDINAL,
                0,
                4,
            )
            .ok()?
            .reply()
            .ok()?;
        let v: Vec<u32> = wa.value32()?.collect();
        let res = conn
            .get_property(
                false,
                root,
                AtomEnum::RESOURCE_MANAGER,
                AtomEnum::STRING,
                0,
                1 << 16,
            )
            .ok()?
            .reply()
            .ok()?;
        let dpi = String::from_utf8_lossy(&res.value)
            .lines()
            .find_map(|l| l.strip_prefix("Xft.dpi:")?.trim().parse::<f32>().ok())?;
        let s = dpi / 96.0;
        let [x, y, w, h] = v.get(..4)?.try_into().ok()?;
        let area = Rect::from_min_size(
            Pos2::new(x as f32 / s, y as f32 / s),
            Vec2::new(w as f32 / s, h as f32 / s),
        );
        Some((area, s))
    }

    /// The picker window, with an X connection and the `_NET_ACTIVE_WINDOW` atom for `activate`.
    static WINDOW: std::sync::OnceLock<(u32, RustConnection, u32, u32)> =
        std::sync::OnceLock::new();

    /// Remember the picker's X11 window and set `_NET_WM_STATE_SKIP_TASKBAR`/`SKIP_PAGER` before
    /// it is mapped, so docks, taskbars and Alt+Tab leave it out (Mutter lists utility windows
    /// otherwise).
    pub fn init(handle: RawWindowHandle) {
        let window = match handle {
            RawWindowHandle::Xlib(h) => h.window as u32,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return,
        };
        let Ok((conn, screen)) = x11rb::connect(None) else {
            return;
        };
        let root = conn.setup().roots[screen].root;
        let atom = |name: &str| {
            conn.intern_atom(false, name.as_bytes())
                .ok()?
                .reply()
                .ok()
                .map(|r| r.atom)
        };
        let (Some(state), Some(task), Some(pager), Some(active)) = (
            atom("_NET_WM_STATE"),
            atom("_NET_WM_STATE_SKIP_TASKBAR"),
            atom("_NET_WM_STATE_SKIP_PAGER"),
            atom("_NET_ACTIVE_WINDOW"),
        ) else {
            return;
        };
        let _ = conn.change_property32(
            PropMode::APPEND,
            window,
            state,
            AtomEnum::ATOM,
            &[task, pager],
        );
        let _ = conn.flush();
        let _ = WINDOW.set((window, conn, active, root));
    }

    /// `_NET_ACTIVE_WINDOW` with source indication 2 (pager), the request docks and taskbars
    /// send: Mutter honours it without the focus-stealing check that applies to apps.
    pub fn activate() {
        let Some((window, conn, active, root)) = WINDOW.get() else {
            return;
        };
        let event = ClientMessageEvent::new(32, *window, *active, [2, 0, 0, 0, 0]);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = conn.send_event(false, *root, mask, event);
        let _ = conn.flush();
    }
}

/// `VCLIP_SCREENSHOT=out.png vclip show` saves the rendered window and exits (README images).
fn screenshot_for_docs(ctx: &egui::Context) {
    let Some(path) = std::env::var_os("VCLIP_SCREENSHOT") else {
        return;
    };
    ctx.request_repaint();
    if ctx.cumulative_pass_nr() != 30 {
        return;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
        egui::ScreenshotCallback::new(move |img| {
            let [w, h] = img.resolution();
            let bytes: Vec<u8> = img
                .pixels()
                .iter()
                .flat_map(|p| p.to_srgba_unmultiplied())
                .collect();
            let _ = image::save_buffer(
                path,
                &bytes,
                w as u32,
                h as u32,
                image::ExtendedColorType::Rgba8,
            );
            std::process::exit(0);
        }),
    ));
}

fn empty_state(ui: &mut egui::Ui, filtered: bool) {
    ui.add_space(110.0);
    ui.vertical_centered(|ui| {
        ui.add(icon(
            if filtered {
                "search-clipboard"
            } else {
                "clipboard"
            },
            32.0,
            FG_DIM,
        ));
        ui.add_space(6.0);
        let msg = if filtered {
            "No results"
        } else {
            "Clipboard is empty"
        };
        ui.label(RichText::new(msg).size(16.0).color(FG));
    });
}

fn kind_icon(k: Kind) -> &'static str {
    match k {
        Kind::Text => "text",
        Kind::Code => "folder-code-legacy",
        Kind::Link => "link",
        Kind::Color => "color",
        Kind::Image => "image",
        Kind::File => "file",
        Kind::Files => "folder",
    }
}

/// Copyous' own symbolic icons when the extension is still installed, else Adwaita's.
/// Loaded at runtime, so no third-party artwork ships in this repo.
const ICONS: &[(&str, &str)] = &[
    ("text", "text-x-generic"),
    ("folder-code-legacy", "text-x-generic"),
    ("link", "insert-link"),
    ("color", "color-select"),
    ("image", "image-x-generic"),
    ("file", "text-x-generic"),
    ("folder", "folder"),
    ("pin", "view-pin"),
    ("settings", "preferences-system"),
    ("clipboard", "edit-paste"),
    ("search-clipboard", "system-search"),
    ("user-trash", "user-trash"),
    ("system-search", "system-search"),
];

fn load_icons(ctx: &egui::Context) {
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let copyous = home.join(".local/share/gnome-shell/extensions/copyous@boerdereinar.dev/icons/hicolor/scalable/actions");
    for (name, fallback) in ICONS {
        let mut paths = vec![copyous.join(format!("{name}-symbolic.svg"))];
        for sub in ["actions", "places", "mimetypes", "status", "categories"] {
            paths.push(std::path::PathBuf::from(format!(
                "/usr/share/icons/Adwaita/symbolic/{sub}/{fallback}-symbolic.svg"
            )));
        }
        if let Some(svg) = paths.iter().find_map(|p| std::fs::read_to_string(p).ok()) {
            ctx.include_bytes(
                format!("bytes://icon/{name}.svg"),
                whiten(&svg).into_bytes(),
            );
        }
    }
}

/// Symbolic icons are drawn in #2e3436 etc.; make every fill white so `tint` sets the colour.
fn whiten(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut rest = svg;
    while let Some(i) = rest.find('#') {
        out.push_str(&rest[..i]);
        let hex = rest[i + 1..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .count();
        let before = &rest[..i];
        if (hex == 3 || hex == 6)
            && (before.ends_with("fill=\"")
                || before.ends_with("fill:")
                || before.ends_with("stroke=\"")
                || before.ends_with("stroke:"))
        {
            out.push_str("#ffffff");
        } else {
            out.push_str(&rest[i..i + 1 + hex]);
        }
        rest = &rest[i + 1 + hex..];
    }
    out.push_str(rest);
    out
}

fn icon(name: &str, size: f32, color: Color32) -> egui::Image<'static> {
    egui::Image::new(format!("bytes://icon/{name}.svg"))
        .fit_to_exact_size(Vec2::splat(size))
        .tint(color)
}

fn ago(now: u64, t: u64) -> String {
    let d = now.saturating_sub(t);
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match d {
        0..60 => "Just now".into(),
        60..3600 => plural(d / 60, "minute"),
        3600..86400 => plural(d / 3600, "hour"),
        86400..172800 => "Yesterday".into(),
        _ if d < 30 * 86400 => plural(d / 86400, "day"),
        _ if d < 365 * 86400 => plural(d / (30 * 86400), "month"),
        _ => plural(d / (365 * 86400), "year"),
    }
}

/// One clipboard card. Returns the action triggered by clicks.
fn card(
    ui: &mut egui::Ui,
    e: &Entry,
    selected: bool,
    now: u64,
    scroll: bool,
    show_header: bool,
) -> Option<Action> {
    let h = if show_header { ITEM_H } else { ITEM_H_COMPACT };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ITEM_W, h), Sense::click());
    if scroll {
        resp.scroll_to_me(Some(Align::Center));
    }
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let hovered = resp.hovered();
    let fill = if selected {
        CARD_SELECTED
    } else if hovered {
        CARD_HOVER
    } else {
        CARD
    };
    let p = ui.painter();
    p.rect_filled(rect, 6.0, fill);
    if selected {
        p.rect_stroke(
            rect.shrink(1.0),
            6.0,
            Stroke::new(2.0, RING),
            egui::StrokeKind::Inside,
        );
    }

    let mut action = None;
    if resp.clicked() {
        action = Some(Action::Paste(e.id));
    }
    if resp.middle_clicked() {
        action = Some(Action::Pin(e.id));
    }

    // Card padding 4px 6px + content padding 6px.
    let inner = rect.shrink2(Vec2::new(6.0, 4.0));
    let header = Rect::from_min_size(
        inner.min + Vec2::new(6.0, 2.0),
        Vec2::new(inner.width() - 8.0, 20.0),
    );
    // Compact cards: the content starts at the top and leaves room for the pin/delete buttons.
    let body = if show_header {
        Rect::from_min_max(
            egui::pos2(inner.min.x + 6.0, header.max.y + 2.0),
            egui::pos2(inner.max.x - 6.0, inner.max.y - 2.0),
        )
    } else {
        Rect::from_min_max(
            egui::pos2(inner.min.x + 6.0, inner.min.y + 6.0),
            egui::pos2(inner.max.x - 46.0, inner.max.y - 4.0),
        )
    };

    let mut hui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(header)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    hui.spacing_mut().item_spacing.x = 4.0;
    if show_header {
        hui.add(icon(kind_icon(e.kind), 11.0, FG_DIM));
        hui.label(RichText::new(e.kind.title()).size(TITLE).color(FG_DIM));
        hui.label(RichText::new("·").size(TIME).color(FG_FAINT));
        hui.label(RichText::new(ago(now, e.time)).size(TIME).color(FG_FAINT));
    }
    // Header buttons appear on hover (header-controls-visibility = visible-on-hover); pinned stays visible.
    if hovered || selected || e.pinned {
        hui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if hovered || selected {
                let del = ui.add(
                    egui::Button::new(icon("user-trash", 10.0, FG_DIM))
                        .frame(false)
                        .min_size(Vec2::splat(18.0)),
                );
                if del.on_hover_text("Delete").clicked() {
                    action = Some(Action::Delete(e.id));
                }
            }
            let pin_color = if e.pinned { FG } else { FG_DIM };
            let pin = ui.add(
                egui::Button::new(icon("pin", 10.0, pin_color))
                    .frame(false)
                    .min_size(Vec2::splat(18.0)),
            );
            if pin
                .on_hover_text(if e.pinned { "Unpin" } else { "Pin" })
                .clicked()
            {
                action = Some(Action::Pin(e.id));
            }
        });
    }

    let mut bui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(Align::Min)),
    );
    bui.set_clip_rect(body.intersect(ui.clip_rect()));
    card_body(&mut bui, e, body);
    action
}

fn card_body(ui: &mut egui::Ui, e: &Entry, body: Rect) {
    match e.kind {
        Kind::Image => image_cover(ui, &format!("file://{}", e.content), body),
        Kind::Color => {
            let c = store::parse_color(e.content.trim()).unwrap_or([0, 0, 0, 255]);
            let color = Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]);
            ui.painter().rect_filled(body, 4.0, color);
            let lum = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
            let text = if lum > 140.0 {
                Color32::BLACK
            } else {
                Color32::WHITE
            };
            ui.painter().text(
                body.center(),
                egui::Align2::CENTER_CENTER,
                e.content.trim(),
                FontId::monospace(BODY),
                text,
            );
        }
        Kind::Code => {
            ui.painter().rect_filled(body, 4.0, PREVIEW_BG);
            let mut job = egui::text::LayoutJob::default();
            for (n, line) in e.content.lines().take(3).enumerate() {
                let fmt = |c| egui::TextFormat {
                    font_id: FontId::monospace(BODY - 1.0),
                    color: c,
                    ..Default::default()
                };
                let sep = if n == 0 { "" } else { "\n" };
                job.append(&format!("{sep}{:>2}  ", n + 1), 0.0, fmt(FG_FAINT));
                job.append(&line.replace('\t', "    "), 0.0, fmt(FG));
            }
            job.wrap.max_width = body.width() - 12.0;
            job.wrap.max_rows = 3;
            job.wrap.break_anywhere = true;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            ui.painter()
                .galley(body.min + Vec2::new(6.0, 3.0), galley, FG);
        }
        Kind::File | Kind::Files => {
            let paths: Vec<String> = e.content.lines().map(store::uri_to_path).collect();
            let first = paths.first().cloned().unwrap_or_default();
            // Only PNG is decoded (image crate built with `png` only).
            let is_img = first.to_lowercase().ends_with(".png");
            if e.kind == Kind::File && is_img && std::path::Path::new(&first).exists() {
                image_cover(ui, &format!("file://{first}"), body);
                return;
            }
            let name = std::path::Path::new(&first)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(first.clone());
            let title = if paths.len() > 1 {
                format!("{name} + {} more", paths.len() - 1)
            } else {
                name
            };
            ui.add(egui::Label::new(RichText::new(title).size(BODY).color(FG)).truncate());
            let dir = std::path::Path::new(&first)
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.add(egui::Label::new(RichText::new(dir).size(TIME).color(FG_DIM)).truncate());
        }
        Kind::Link => {
            ui.add(
                egui::Label::new(
                    RichText::new(e.content.trim())
                        .size(BODY)
                        .color(Color32::from_rgb(0x99, 0xc1, 0xf1)),
                )
                .wrap(),
            );
        }
        Kind::Text => {
            // Collapse runs of blank lines so the 3-line preview shows actual text.
            let mut text = String::new();
            for line in e.content.lines().filter(|l| !l.trim().is_empty()).take(4) {
                text.push_str(line.trim_end());
                text.push('\n');
            }
            let mut job = egui::text::LayoutJob::simple(
                text.trim_end().to_string(),
                FontId::proportional(BODY),
                FG,
                body.width(),
            );
            job.wrap.max_rows = 3;
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            ui.painter().galley(body.min, galley, FG);
        }
    }
}

/// Paint an image filling `rect`, cropped to keep aspect (CSS background-size: cover).
fn image_cover(ui: &mut egui::Ui, uri: &str, rect: Rect) {
    let img = egui::Image::new(uri.to_string());
    match img.load_for_size(ui.ctx(), rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            let (tw, th) = (texture.size.x.max(1.0), texture.size.y.max(1.0));
            let (rw, rh) = (rect.width(), rect.height());
            let scale = (rw / tw).max(rh / th);
            let (vw, vh) = ((rw / scale) / tw, (rh / scale) / th);
            let uv = Rect::from_center_size(egui::pos2(0.5, 0.5), Vec2::new(vw, vh));
            egui::Image::from_texture(texture)
                .uv(uv)
                .corner_radius(4)
                .paint_at(ui, rect);
        }
        Ok(_) => {
            ui.painter().rect_filled(rect, 4.0, PREVIEW_BG);
            ui.ctx().request_repaint();
        }
        Err(_) => {
            ui.painter().rect_filled(rect, 4.0, PREVIEW_BG);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Image missing",
                FontId::proportional(TIME),
                FG_DIM,
            );
        }
    }
}
