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

mod card;
mod icons;
mod instance;
mod place;

use card::{card, empty_state};
use icons::{icon, load_icons};
use instance::{CTX, OPEN, SOCK_ID, acquire, close, release, sock_id};
use place::{at_caret, caret, place};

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
// GNOME yellow 2, for problems shown in the picker.
const WARN: Color32 = Color32::from_rgb(0xf8, 0xe4, 0x5c);
const RING: Color32 = Color32::from_rgba_premultiplied(169, 143, 178, 204);

// 11pt shell font = 14.67 px; body 0.9em, title 0.8em, time 0.75em.
const BODY: f32 = 13.2;
const TITLE: f32 = 11.7;
const TIME: f32 = 11.0;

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
    /// The daemon's `status` reply when the picker opened; `None`: daemon not running.
    daemon: Option<String>,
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
            daemon: crate::query("status"),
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
                    if self.daemon.is_none() {
                        ui.label(
                            RichText::new("Daemon not running: run `vclip doctor`.")
                                .size(TIME)
                                .color(WARN),
                        );
                    }
                });

            if self.show_settings {
                let denied = self
                    .daemon
                    .as_deref()
                    .is_some_and(|s| s.contains("uinput=denied"));
                settings_page(ui, &mut self.settings, denied);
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
/// `uinput_denied`: the daemon cannot press keys, so auto-paste only copies.
fn settings_page(ui: &mut egui::Ui, s: &mut Settings, uinput_denied: bool) {
    let before = s.clone();
    egui::Frame::new()
        .inner_margin(Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            let text = |t: &str| RichText::new(t).size(BODY).color(FG);
            let note = |t: &str| RichText::new(t).size(TIME).color(FG_DIM);
            ui.checkbox(&mut s.auto_paste, text("Paste into the app after choosing"));
            if uinput_denied {
                ui.label(
                    RichText::new(
                        "The daemon cannot write /dev/uinput, so entries are only copied. \
                         See \"Access to /dev/uinput\" in the README.",
                    )
                    .size(TIME)
                    .color(WARN),
                );
            }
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
