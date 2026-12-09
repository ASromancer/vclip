//! Symbolic icons, loaded at runtime from Copyous or Adwaita.

use super::*;

pub(super) fn kind_icon(k: Kind) -> &'static str {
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
pub(super) const ICONS: &[(&str, &str)] = &[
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

pub(super) fn load_icons(ctx: &egui::Context) {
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
pub(super) fn whiten(svg: &str) -> String {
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

pub(super) fn icon(name: &str, size: f32, color: Color32) -> egui::Image<'static> {
    egui::Image::new(format!("bytes://icon/{name}.svg"))
        .fit_to_exact_size(Vec2::splat(size))
        .tint(color)
}
