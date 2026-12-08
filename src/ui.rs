//! The picker window: a compact vertical card list modelled on the user's Copyous setup
//! (vertical, 330 px cards, 84 px tall, dark default theme, Win+V-like header).

use crate::store::{self, Entry, Kind};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Key, Margin,
    Modifiers, Rect, RichText, Sense, Stroke, Vec2,
};
use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;

// Geometry (logical px) from the Copyous settings + local CSS override.
const ITEM_W: f32 = 330.0;
const ITEM_H: f32 = 84.0;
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

pub fn toggle() -> Result<(), Box<dyn std::error::Error>> {
    let sock = crate::socket_path("vclip-ui.sock");
    if let Ok(mut s) = UnixStream::connect(&sock) {
        let _ = s.write_all(b"close\n");
        return Ok(());
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Clipboard")
            .with_app_id("vclip")
            .with_inner_size([WIN_W, WIN_H])
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(),
        ..Default::default()
    };
    let res = eframe::run_native(
        "vclip",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                // Any connection = "Super+V pressed again" → close (Copyous 'toggle' behaviour).
                if listener.incoming().next().is_some() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                }
            });
            setup_style(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            load_icons(&cc.egui_ctx);
            Ok(Box::new(Picker::new()))
        }),
    );
    let _ = std::fs::remove_file(&sock);
    res.map_err(|e| e.to_string().into())
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, path, family) in [
        (
            "ubuntu-sans",
            "/usr/share/fonts/truetype/ubuntu/UbuntuSans[wdth,wght].ttf",
            FontFamily::Proportional,
        ),
        (
            "ubuntu-sans-mono",
            "/usr/share/fonts/truetype/ubuntu/UbuntuSansMono[wght].ttf",
            FontFamily::Monospace,
        ),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            // System font first; egui's bundled fonts stay as fallback for the icon glyphs.
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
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

    fn act(&mut self, ctx: &egui::Context, act: Action) {
        match act {
            Action::Paste(id) => {
                send(&format!("paste {id}"));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        screenshot_for_docs(&ctx);

        // Close on Escape or when focus moves elsewhere (Copyous hides on focus loss).
        let focused = ctx.input(|i| i.focused);
        if focused {
            self.had_focus = true;
        } else if self.had_focus {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        let visible = self.visible();
        if self.selected >= visible.len() {
            self.selected = visible.len().saturating_sub(1);
        }
        let sel_id = visible.get(self.selected).map(|&i| self.entries[i].id);

        // Keyboard navigation, taken before the search box can see the keys.
        let mut action = None;
        ctx.input_mut(|i| {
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
                            if !r.has_focus() {
                                r.request_focus();
                            }
                            if r.changed() {
                                self.selected = 0;
                            }
                        },
                    );
                });

            egui::ScrollArea::vertical()
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([false, false])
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
                            for (pos, &i) in visible.iter().enumerate() {
                                let e = &self.entries[i];
                                let is_sel = pos == self.selected;
                                if let Some(a) =
                                    card(ui, e, is_sel, now, is_sel && self.scroll_to_selected)
                                {
                                    action = Some(a);
                                }
                            }
                            self.scroll_to_selected = false;
                        });
                });
        }

        if let Some(a) = action {
            self.act(&ctx, a);
        }
    }
}

/// `VCLIP_SCREENSHOT=out.png vclip show` saves the rendered window and exits (README images).
fn screenshot_for_docs(ctx: &egui::Context) {
    let Some(path) = std::env::var_os("VCLIP_SCREENSHOT") else {
        return;
    };
    ctx.request_repaint();
    if ctx.cumulative_pass_nr() != 5 {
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
fn card(ui: &mut egui::Ui, e: &Entry, selected: bool, now: u64, scroll: bool) -> Option<Action> {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ITEM_W, ITEM_H), Sense::click());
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
    let body = Rect::from_min_max(
        egui::pos2(inner.min.x + 6.0, header.max.y + 2.0),
        egui::pos2(inner.max.x - 6.0, inner.max.y - 2.0),
    );

    let mut hui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(header)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    hui.spacing_mut().item_spacing.x = 4.0;
    hui.add(icon(kind_icon(e.kind), 11.0, FG_DIM));
    hui.label(RichText::new(e.kind.title()).size(TITLE).color(FG_DIM));
    hui.label(RichText::new("·").size(TIME).color(FG_FAINT));
    hui.label(RichText::new(ago(now, e.time)).size(TIME).color(FG_FAINT));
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
