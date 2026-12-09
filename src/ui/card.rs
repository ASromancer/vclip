//! Clipboard cards: header, content preview, image cover, empty state.

use super::*;

use super::icons::kind_icon;

pub(super) fn empty_state(ui: &mut egui::Ui, filtered: bool) {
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

pub(super) fn ago(now: u64, t: u64) -> String {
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
pub(super) fn card(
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

pub(super) fn card_body(ui: &mut egui::Ui, e: &Entry, body: Rect) {
    match e.kind {
        Kind::Image => {
            let path = store::image_path(&e.content).unwrap_or_default();
            image_cover(ui, &format!("file://{}", path.display()), body);
        }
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
pub(super) fn image_cover(ui: &mut egui::Ui, uri: &str, rect: Rect) {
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
