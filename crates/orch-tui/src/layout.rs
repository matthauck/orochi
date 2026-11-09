//! Screen geometry: the split between list and detail, the list's scroll window and the
//! transcript's reading column. Pure functions of sizes so the renderer, the reducer (scroll
//! maths, mouse hit-testing) and the tests agree.

use crate::model::Row;
use ratatui::layout::Rect;

/// Below this width the screen is one pane at a time (list, or the open task).
pub const SPLIT_MIN_W: u16 = 100;
pub const LIST_MIN_W: u16 = 28;
/// Widest reading column for transcript prose.
pub const MEASURE: u16 = 88;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub top: Rect,
    pub body: Rect,
    pub status: Rect,
    /// The list pane, when it is on screen.
    pub list: Option<Rect>,
    /// The one-column divider between list and detail (split mode only).
    pub divider: Option<Rect>,
    /// The detail pane (open task, or the preview of the cursor item), when on screen.
    pub detail: Option<Rect>,
}

/// Width of the list pane in split mode: ~30% of the screen, 32..=46 columns, then the user's
/// `<` / `>` adjustment, never narrower than [`LIST_MIN_W`] nor wider than half the screen.
pub fn list_width(total: u16, adjust: i16) -> u16 {
    let base = (total as i32 * 3 / 10).clamp(32, 46);
    let w = (base + adjust as i32).clamp(LIST_MIN_W as i32, (total / 2).max(LIST_MIN_W) as i32);
    w as u16
}

/// Lay the screen out. `hidden` (ctrl-b) collapses the split: the open task takes the whole
/// width, and on the list screen the list does (no preview).
pub fn geometry(area: Rect, adjust: i16, hidden: bool, task_open: bool) -> Geometry {
    let top = Rect {
        height: 1.min(area.height),
        ..area
    };
    let status = Rect {
        y: area.y + area.height.saturating_sub(1),
        height: 1.min(area.height),
        ..area
    };
    let body = Rect {
        y: area.y + top.height,
        height: area.height.saturating_sub(top.height + status.height),
        ..area
    };
    let split = area.width >= SPLIT_MIN_W && !hidden;
    if split {
        let lw = list_width(area.width, adjust);
        let list = Rect { width: lw, ..body };
        let divider = Rect {
            x: body.x + lw,
            width: 1,
            ..body
        };
        let detail = Rect {
            x: body.x + lw + 1,
            width: body.width.saturating_sub(lw + 1),
            ..body
        };
        return Geometry {
            top,
            body,
            status,
            list: Some(list),
            divider: Some(divider),
            detail: Some(detail),
        };
    }
    let (list, detail) = if task_open {
        (None, Some(body))
    } else {
        (Some(body), None)
    };
    Geometry {
        top,
        body,
        status,
        list,
        divider: None,
        detail,
    }
}

/// Rows of text a list row occupies: a group header is one line, an item two.
pub fn row_height(r: &Row) -> usize {
    if r.header || r.section.is_some() {
        1
    } else {
        2
    }
}

pub fn heights(rows: &[Row]) -> Vec<usize> {
    rows.iter().map(row_height).collect()
}

/// New first visible row so that row `cursor` is fully inside a window of `h` lines, moving the
/// window as little as possible from `top`. When the cursor is the first item of a group its
/// header scrolls in with it.
pub fn adjust_top(
    heights: &[usize],
    is_header: &[bool],
    cursor: usize,
    top: usize,
    h: usize,
) -> usize {
    if heights.is_empty() || h == 0 {
        return 0;
    }
    let cursor = cursor.min(heights.len() - 1);
    // Include the group header directly above the cursor.
    let first = if cursor > 0 && is_header.get(cursor - 1) == Some(&true) {
        cursor - 1
    } else {
        cursor
    };
    let mut top = top.min(heights.len() - 1);
    if first < top {
        top = first;
    }
    // Scroll down until the cursor row's last line fits.
    loop {
        let used: usize = heights[top..=cursor].iter().sum();
        if used <= h || top >= cursor {
            break;
        }
        top += 1;
    }
    // Do not leave blank space under the list when the window could show more rows.
    while top > 0 {
        let used: usize = heights[top - 1..].iter().sum();
        if used > h {
            break;
        }
        top -= 1;
    }
    top
}

/// The row at line `y` (0 = first line of the pane) of a list window starting at row `top`.
pub fn row_at(heights: &[usize], top: usize, y: usize) -> Option<usize> {
    let mut line = 0;
    for (i, h) in heights.iter().enumerate().skip(top) {
        if y < line + h {
            return Some(i);
        }
        line += h;
    }
    None
}

/// The transcript's reading column inside a pane `avail` columns wide: (left margin, width).
pub fn column(avail: u16) -> (u16, u16) {
    if avail <= 24 {
        return (0, avail);
    }
    let width = avail.saturating_sub(4).min(MEASURE);
    let margin = ((avail - width) / 2).max(2).min(avail - width);
    (margin, width)
}

pub fn contains(r: Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(w: u16, h: u16) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }
    }

    #[test]
    fn list_width_is_clamped_and_adjustable() {
        assert_eq!(list_width(100, 0), 32);
        assert_eq!(list_width(120, 0), 36);
        assert_eq!(list_width(300, 0), 46);
        assert_eq!(list_width(120, 8), 44);
        assert_eq!(list_width(120, -50), LIST_MIN_W);
        assert_eq!(list_width(120, 50), 60, "never more than half");
    }

    #[test]
    fn wide_screens_split_with_one_divider_column() {
        let g = geometry(area(120, 36), 0, false, false);
        let (l, d, p) = (g.list.unwrap(), g.divider.unwrap(), g.detail.unwrap());
        assert_eq!((l.x, l.width), (0, 36));
        assert_eq!((d.x, d.width), (36, 1));
        assert_eq!((p.x, p.width), (37, 83));
        assert_eq!(l.height, 34, "top and status bars take two lines");
        assert_eq!(g.top.height, 1);
        assert_eq!(g.status.y, 35);
    }

    #[test]
    fn narrow_screens_show_one_pane() {
        let g = geometry(area(80, 24), 0, false, false);
        assert!(g.list.is_some() && g.detail.is_none() && g.divider.is_none());
        let g = geometry(area(80, 24), 0, false, true);
        assert!(g.list.is_none() && g.detail.unwrap().width == 80);
    }

    #[test]
    fn hidden_list_gives_the_width_back() {
        let g = geometry(area(120, 36), 0, true, true);
        assert!(g.list.is_none() && g.detail.unwrap().width == 120);
        let g = geometry(area(120, 36), 0, true, false);
        assert!(g.list.unwrap().width == 120 && g.detail.is_none());
    }

    #[test]
    fn tiny_areas_do_not_underflow() {
        for (w, h) in [(0, 0), (1, 1), (10, 2), (99, 3), (100, 1)] {
            let g = geometry(area(w, h), 0, false, true);
            assert!(g.body.height <= h);
        }
    }

    fn items(n: usize) -> (Vec<usize>, Vec<bool>) {
        // header, then n two-line items.
        let mut h = vec![1];
        let mut hd = vec![true];
        for _ in 0..n {
            h.push(2);
            hd.push(false);
        }
        (h, hd)
    }

    #[test]
    fn window_follows_the_cursor_minimally() {
        let (h, hd) = items(10);
        // 9 lines show the header + 4 items.
        assert_eq!(adjust_top(&h, &hd, 1, 0, 9), 0);
        assert_eq!(adjust_top(&h, &hd, 4, 0, 9), 0, "row 4 ends on line 9");
        assert_eq!(
            adjust_top(&h, &hd, 5, 0, 9),
            2,
            "one step down scrolls one item"
        );
        // Moving back up only scrolls when the cursor leaves the window.
        assert_eq!(adjust_top(&h, &hd, 4, 2, 9), 2);
        assert_eq!(
            adjust_top(&h, &hd, 1, 2, 9),
            0,
            "the header comes back with the first item"
        );
    }

    #[test]
    fn window_never_leaves_blank_space() {
        let (h, hd) = items(3);
        // 7 lines of content, 20 available: always from the top.
        assert_eq!(adjust_top(&h, &hd, 3, 2, 20), 0);
        assert_eq!(adjust_top(&[], &[], 0, 0, 5), 0);
    }

    #[test]
    fn hit_testing_maps_lines_to_rows() {
        let (h, _) = items(4);
        assert_eq!(row_at(&h, 0, 0), Some(0), "header");
        assert_eq!(row_at(&h, 0, 1), Some(1));
        assert_eq!(row_at(&h, 0, 2), Some(1), "second line of the same item");
        assert_eq!(row_at(&h, 0, 3), Some(2));
        assert_eq!(row_at(&h, 2, 0), Some(2), "window starting at row 2");
        assert_eq!(row_at(&h, 0, 99), None);
    }

    #[test]
    fn reading_column_is_centered_and_capped() {
        assert_eq!(column(60), (2, 56));
        let (m, w) = column(200);
        assert_eq!(w, MEASURE);
        assert_eq!(m, (200 - MEASURE) / 2);
        assert_eq!(column(10), (0, 10));
        let (m, w) = column(83);
        assert!(m >= 2 && m + w <= 83);
    }
}
