//! Where the picker opens: at the text caret, or at a fixed spot in the work area.

use super::*;

/// The text caret in logical px, from the daemon's IBus watcher (`None` outside a text field).
pub(super) fn caret(scale: f32) -> Option<Rect> {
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
pub(super) fn parse_caret(line: &str, scale: f32) -> Option<Rect> {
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
pub(super) fn at_caret(c: Rect, area: Rect, size: Vec2) -> Pos2 {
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
pub(super) fn place(position: Position, area: Rect, size: Vec2) -> Pos2 {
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
