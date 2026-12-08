//! Clipboard history: a JSON file written by the daemon, read by the UI.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub const HISTORY_LENGTH: usize = 50;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Code,
    Link,
    Color,
    Image,
    File,
    Files,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Text => "Text",
            Kind::Code => "Code",
            Kind::Link => "Link",
            Kind::Color => "Color",
            Kind::Image => "Image",
            Kind::File => "File",
            Kind::Files => "Files",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub id: u64,
    pub kind: Kind,
    /// Text for text kinds, PNG path for Image, newline-separated file:// URIs for File(s).
    pub content: String,
    #[serde(default)]
    pub pinned: bool,
    /// Unix seconds of the last copy.
    pub time: u64,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("vclip")
}

pub fn images_dir() -> PathBuf {
    data_dir().join("images")
}

/// Behaviour switches edited from the picker's settings page; missing keys take the defaults.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    /// Press the paste key in the app after choosing; off = only put the entry on the clipboard.
    pub auto_paste: bool,
    pub paste_key: PasteKey,
    /// Open just below the text caret, like Win+V; `position` is used outside text fields.
    pub at_caret: bool,
    pub position: Position,
    pub close_on_focus_loss: bool,
    /// Type + time line on every card; off = compact cards with only the content.
    pub show_header: bool,
}

/// Where the picker opens when there is no text caret to open at.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Position {
    BottomRight,
    BottomCenter,
    Center,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum PasteKey {
    ShiftInsert,
    CtrlV,
    CtrlShiftV,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_paste: true,
            paste_key: PasteKey::ShiftInsert,
            at_caret: true,
            position: Position::BottomCenter,
            close_on_focus_loss: true,
            show_header: true,
        }
    }
}

impl Settings {
    fn path() -> PathBuf {
        data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        std::fs::read(Self::path())
            .map(|b| Self::parse(&b))
            .unwrap_or_default()
    }

    /// Missing keys take their defaults. A file that does not parse (e.g. a value from another
    /// vclip version) falls back to all defaults; the next change in the settings page rewrites it.
    fn parse(bytes: &[u8]) -> Self {
        serde_json::from_slice(bytes).unwrap_or_default()
    }

    pub fn save(&self) {
        ensure_private_dirs();
        if let Ok(bytes) = serde_json::to_vec_pretty(self)
            && let Err(e) = write_private(&Self::path(), &bytes)
        {
            eprintln!("saving settings failed: {e}");
        }
    }
}

pub fn history_path() -> PathBuf {
    data_dir().join("history.json")
}

/// Create the data dirs owner-only (0700): the history holds whatever was copied.
pub fn ensure_private_dirs() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    for dir in [data_dir(), images_dir()] {
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
}

/// Write `bytes` to `path` atomically (tmp + rename) with mode 0600.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// `None` if there is no history file yet. A file that fails to parse is moved aside
/// (`history.json.bad-<unix time>`) so it is never overwritten, and an empty history is used.
pub fn load_from(path: &std::path::Path) -> Option<Vec<Entry>> {
    let bytes = std::fs::read(path).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let bad = path.with_extension(format!("json.bad-{}", now()));
            eprintln!("history unreadable ({e}); moved to {}", bad.display());
            let _ = std::fs::rename(path, &bad);
            Some(Vec::new())
        }
    }
}

pub fn load() -> Vec<Entry> {
    load_from(&history_path()).unwrap_or_default()
}

pub fn save(entries: &[Entry]) {
    if let Ok(bytes) = serde_json::to_vec(entries)
        && let Err(e) = write_private(&history_path(), &bytes)
    {
        eprintln!("saving history failed: {e}");
    }
}

fn drop_entry_files(e: &Entry) {
    if e.kind == Kind::Image {
        let _ = std::fs::remove_file(&e.content);
    }
}

/// Add or bump an entry (newest first). Returns its id.
pub fn add(entries: &mut Vec<Entry>, kind: Kind, content: String) -> u64 {
    if let Some(i) = entries
        .iter()
        .position(|e| e.kind == kind && e.content == content)
    {
        let mut e = entries.remove(i);
        e.time = now();
        let id = e.id;
        entries.insert(0, e);
        return id;
    }
    // Microsecond ids never repeat after a delete, so a stale picker cannot hit the wrong entry.
    let micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0);
    let id = micros.max(entries.iter().map(|e| e.id).max().unwrap_or(0) + 1);
    entries.insert(
        0,
        Entry {
            id,
            kind,
            content,
            pinned: false,
            time: now(),
        },
    );
    // Pinned entries never count against the limit (Copyous "keep-pinned-and-tagged").
    let mut unpinned = 0;
    entries.retain(|e| {
        if e.pinned {
            return true;
        }
        unpinned += 1;
        if unpinned > HISTORY_LENGTH {
            drop_entry_files(e);
            false
        } else {
            true
        }
    });
    id
}

pub fn bump(entries: &mut Vec<Entry>, id: u64) -> Option<Entry> {
    let i = entries.iter().position(|e| e.id == id)?;
    let mut e = entries.remove(i);
    e.time = now();
    entries.insert(0, e.clone());
    Some(e)
}

pub fn toggle_pin(entries: &mut [Entry], id: u64) {
    if let Some(e) = entries.iter_mut().find(|e| e.id == id) {
        e.pinned = !e.pinned;
    }
}

pub fn delete(entries: &mut Vec<Entry>, id: u64) {
    entries.retain(|e| {
        if e.id == id {
            drop_entry_files(e);
            false
        } else {
            true
        }
    });
}

/// Clear history, keeping pinned entries (like Copyous and Win+V "Clear all").
pub fn clear(entries: &mut Vec<Entry>) {
    entries.retain(|e| {
        if !e.pinned {
            drop_entry_files(e);
        }
        e.pinned
    });
}

pub fn classify_text(text: &str) -> Kind {
    let t = text.trim();
    let single_line = !t.contains('\n');
    if single_line
        && ["http://", "https://", "ftp://"]
            .iter()
            .any(|p| t.starts_with(p))
        && !t.contains(' ')
    {
        return Kind::Link;
    }
    if single_line && is_color(t) {
        return Kind::Color;
    }
    let lines: Vec<&str> = t.lines().collect();
    if lines.len() >= 2 {
        let codeish = lines
            .iter()
            .filter(|l| {
                let l = l.trim_end();
                l.ends_with(';')
                    || l.ends_with('{')
                    || l.ends_with('}')
                    || l.ends_with(':')
                    || l.starts_with("    ")
                    || l.starts_with('\t')
            })
            .count();
        if codeish * 2 >= lines.len() {
            return Kind::Code;
        }
    }
    Kind::Text
}

pub fn is_color(t: &str) -> bool {
    parse_color(t).is_some()
}

/// `#rgb`, `#rrggbb`, `#rrggbbaa` → (r, g, b, a).
pub fn parse_color(t: &str) -> Option<[u8; 4]> {
    let h = t.strip_prefix('#')?;
    if !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |s: &str| u8::from_str_radix(s, 16).ok();
    match h.len() {
        3 => {
            let v: Vec<u8> = h
                .chars()
                .map(|c| byte(&c.to_string().repeat(2)))
                .collect::<Option<_>>()?;
            Some([v[0], v[1], v[2], 255])
        }
        6 | 8 => Some([
            byte(&h[0..2])?,
            byte(&h[2..4])?,
            byte(&h[4..6])?,
            if h.len() == 8 { byte(&h[6..8])? } else { 255 },
        ]),
        _ => None,
    }
}

pub fn classify_uris(uris: &str) -> Kind {
    if uris.lines().filter(|l| !l.trim().is_empty()).count() > 1 {
        Kind::Files
    } else {
        Kind::File
    }
}

/// `file:///a%20b` → `/a b`.
pub fn uri_to_path(uri: &str) -> String {
    let s = uri
        .trim()
        .strip_prefix("file://")
        .unwrap_or(uri.trim())
        .as_bytes();
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && i + 2 < s.len()
            && let Ok(b) =
                u8::from_str_radix(std::str::from_utf8(&s[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// "2026-12-08T03:33:48.161324Z" → unix seconds.
fn parse_iso(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (hh, mm, ss) = (n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + hh * 3600 + mm * 60 + ss).ok()
}

/// One-time import of an existing Copyous JSON history (text, links, code, images, files).
pub fn import_copyous() -> Vec<Entry> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let src = home.join(".local/share/copyous@boerdereinar.dev/clipboard.json");
    let Ok(bytes) = std::fs::read(&src) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Vec::new();
    };
    ensure_private_dirs();
    let mut out = Vec::new();
    for (i, e) in json["entries"].as_array().into_iter().flatten().enumerate() {
        let Some(content) = e["content"].as_str() else {
            continue;
        };
        let kind = match e["type"].as_str().unwrap_or("") {
            "Image" => {
                let Some(path) = content.strip_prefix("file://") else {
                    continue;
                };
                let dst = images_dir().join(format!("copyous-{i}.png"));
                let Ok(png) = std::fs::read(path) else {
                    continue;
                };
                if write_private(&dst, &png).is_err() {
                    continue;
                }
                out.push((Kind::Image, dst.to_string_lossy().into_owned(), e));
                continue;
            }
            "File" => Kind::File,
            "Files" => Kind::Files,
            "Link" => Kind::Link,
            "Code" => Kind::Code,
            "Color" => Kind::Color,
            _ => Kind::Text,
        };
        out.push((kind, content.to_string(), e));
    }
    // Copyous stores oldest first; we keep newest first.
    let mut entries: Vec<Entry> = out
        .into_iter()
        .enumerate()
        .map(|(i, (kind, content, e))| Entry {
            id: i as u64 + 1,
            kind,
            content,
            pinned: e["pinned"].as_bool().unwrap_or(false),
            time: e["datetime"]
                .as_str()
                .and_then(parse_iso)
                .unwrap_or_else(now),
        })
        .collect();
    entries.sort_by_key(|a| std::cmp::Reverse(a.time));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify() {
        assert_eq!(classify_text("https://example.com/a"), Kind::Link);
        assert_eq!(classify_text("see https://example.com"), Kind::Text);
        assert_eq!(classify_text("#ff00aa"), Kind::Color);
        assert_eq!(
            classify_text("fn main() {\n    println!(\"hi\");\n}"),
            Kind::Code
        );
        assert_eq!(classify_text("hello\nworld"), Kind::Text);
        assert_eq!(parse_color("#abc"), Some([0xaa, 0xbb, 0xcc, 255]));
        assert_eq!(
            uri_to_path("file:///home/a%20b/T%E1%BB%87p.txt"),
            "/home/a b/Tệp.txt"
        );
        assert_eq!(uri_to_path("file:///x%2"), "/x%2");
    }

    #[test]
    fn corrupt_history_is_moved_aside_not_lost() {
        let dir = std::env::temp_dir().join(format!("vclip-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.json");
        assert!(load_from(&path).is_none(), "missing file = first run");
        std::fs::write(&path, b"[{\"id\":1,").unwrap();
        assert_eq!(
            load_from(&path).map(|v| v.len()),
            Some(0),
            "corrupt file must not look like a first run"
        );
        assert!(!path.exists());
        let bad = std::fs::read_dir(&dir).unwrap().flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("history.json.bad-")
        });
        assert!(bad, "corrupt file kept for recovery");
        write_private(&path, b"[]").unwrap();
        assert_eq!(
            load_from(&path).map(|v| v.len()),
            Some(0),
            "cleared history stays empty"
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn iso() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-12-08T03:33:48.161324Z"), Some(1796700828));
    }

    #[test]
    fn add_dedupes_and_limits() {
        let mut v = Vec::new();
        let a = add(&mut v, Kind::Text, "a".into());
        add(&mut v, Kind::Text, "b".into());
        assert_eq!(add(&mut v, Kind::Text, "a".into()), a);
        assert_eq!(v[0].content, "a");
        toggle_pin(&mut v, a);
        for i in 0..(HISTORY_LENGTH + 10) {
            add(&mut v, Kind::Text, i.to_string());
        }
        assert_eq!(v.len(), HISTORY_LENGTH + 1);
        assert!(v.iter().any(|e| e.id == a && e.pinned));
        clear(&mut v);
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn settings_parse() {
        assert_eq!(Settings::parse(b"{}"), Settings::default());
        let s = Settings::parse(br#"{"auto_paste":false,"paste_key":"CtrlV"}"#);
        assert!(!s.auto_paste);
        assert_eq!(s.paste_key, PasteKey::CtrlV);
        assert!(s.at_caret);
        assert_eq!(s.position, Position::BottomCenter);
        assert_eq!(
            Settings::parse(br#"{"paste_key":"Nope"}"#),
            Settings::default()
        );
    }
}
