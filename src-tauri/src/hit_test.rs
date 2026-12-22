//! Click-through decision logic. Pure functions only, so they can be unit-tested without Tauri.
//!
//! The overlay window ignores the mouse by default. Rust reads the cursor position about 40 times
//! a second and calls this function to decide whether the window should accept the mouse (cursor
//! is over an interactive element) or let clicks pass through to the window behind it.

use serde::{Deserialize, Serialize};

/// A rectangle in physical pixels, relative to the top-left corner of the overlay's client area.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    fn is_valid(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w > 0.0
            && self.h > 0.0
    }

    /// Left and top edges are inside, right and bottom edges are outside.
    pub fn contains(&self, px: f64, py: f64) -> bool {
        self.is_valid()
            && px >= self.x
            && px < self.x + self.w
            && py >= self.y
            && py < self.y + self.h
    }
}

/// Returns `true` when the window should accept mouse input (be "interactive").
///
/// Rules, in order:
/// 1. **Fail-safe:** with no usable rectangles the window stays interactive, so the user can never
///    be locked out.
/// 2. The cursor is inside an interactive rectangle: interactive.
/// 3. **Held button:** if the left button is down and the window was already interactive (a pill
///    drag or scrollbar thumb drag started on the overlay), stay interactive until release.
/// 4. Otherwise click-through.
pub fn decide_interactive(
    rects: &[Rect],
    cursor_rel: (f64, f64),
    button_down: bool,
    currently_interactive: bool,
) -> bool {
    if !rects.iter().any(Rect::is_valid) {
        return true;
    }
    if rects.iter().any(|r| r.contains(cursor_rel.0, cursor_rel.1)) {
        return true;
    }
    button_down && currently_interactive
}

/// True when at least one region inside `[0, win_w) x [0, win_h)` lies outside all valid rects.
/// Empty or invalid rect lists return `false` because the fail-safe keeps the window interactive.
pub fn has_see_through_gap(rects: &[Rect], win_w: f64, win_h: f64) -> bool {
    if !win_w.is_finite() || !win_h.is_finite() || win_w <= 0.0 || win_h <= 0.0 {
        return false;
    }
    let valid: Vec<&Rect> = rects.iter().filter(|r| r.is_valid()).collect();
    if valid.is_empty() {
        return false;
    }
    let mut xs = vec![0.0, win_w];
    let mut ys = vec![0.0, win_h];
    for r in &valid {
        xs.push(r.x.clamp(0.0, win_w));
        xs.push((r.x + r.w).clamp(0.0, win_w));
        ys.push(r.y.clamp(0.0, win_h));
        ys.push((r.y + r.h).clamp(0.0, win_h));
    }
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    for wx in xs.windows(2) {
        if wx[1] - wx[0] <= 0.5 {
            continue;
        }
        let cx = (wx[0] + wx[1]) * 0.5;
        for wy in ys.windows(2) {
            if wy[1] - wy[0] <= 0.5 {
                continue;
            }
            let cy = (wy[0] + wy[1]) * 0.5;
            if !valid.iter().any(|r| r.contains(cx, cy)) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn inside_is_interactive() {
        let rects = [r(10.0, 10.0, 100.0, 50.0)];
        assert!(decide_interactive(&rects, (20.0, 20.0), false, false));
    }

    #[test]
    fn outside_is_click_through() {
        let rects = [r(10.0, 10.0, 100.0, 50.0)];
        assert!(!decide_interactive(&rects, (500.0, 500.0), false, true));
        assert!(!decide_interactive(&rects, (500.0, 500.0), false, false));
    }

    #[test]
    fn edges_left_top_inclusive_right_bottom_exclusive() {
        let rects = [r(10.0, 10.0, 100.0, 50.0)];
        assert!(decide_interactive(&rects, (10.0, 10.0), false, false));
        assert!(!decide_interactive(&rects, (110.0, 30.0), false, false));
        assert!(!decide_interactive(&rects, (30.0, 60.0), false, false));
        assert!(decide_interactive(&rects, (109.999, 59.999), false, false));
    }

    #[test]
    fn empty_rect_list_fails_safe_to_interactive() {
        assert!(decide_interactive(&[], (5.0, 5.0), false, false));
        assert!(decide_interactive(&[], (5.0, 5.0), false, true));
    }

    #[test]
    fn only_invalid_rects_fail_safe_to_interactive() {
        let rects = [r(f64::NAN, 0.0, 10.0, 10.0), r(0.0, 0.0, 0.0, 10.0)];
        assert!(decide_interactive(&rects, (500.0, 500.0), false, false));
    }

    #[test]
    fn invalid_rects_are_ignored_when_valid_ones_exist() {
        let rects = [r(f64::NAN, 0.0, 10.0, 10.0), r(0.0, 0.0, 50.0, 50.0)];
        assert!(decide_interactive(&rects, (10.0, 10.0), false, false));
        assert!(!decide_interactive(&rects, (500.0, 500.0), false, false));
    }

    #[test]
    fn held_button_keeps_an_interactive_window_interactive() {
        let rects = [r(10.0, 10.0, 100.0, 50.0)];
        // Drag started on the pill and the cursor lags outside the rectangle.
        assert!(decide_interactive(&rects, (500.0, 500.0), true, true));
        // Released: back to click-through.
        assert!(!decide_interactive(&rects, (500.0, 500.0), false, true));
    }

    #[test]
    fn held_button_does_not_capture_a_click_that_started_elsewhere() {
        let rects = [r(10.0, 10.0, 100.0, 50.0)];
        // Button already down while the window was click-through (drag started in another app).
        assert!(!decide_interactive(&rects, (500.0, 500.0), true, false));
    }

    #[test]
    fn pill_and_scrollbar_are_interactive_card_body_is_click_through() {
        let pill = r(8.0, 8.0, 404.0, 40.0);
        let scrollbar = r(397.0, 62.0, 12.0, 448.0);
        let rects = [pill, scrollbar];
        // Pill is interactive.
        assert!(decide_interactive(&rects, (50.0, 20.0), false, false));
        // Narrow scrollbar strip is interactive.
        assert!(decide_interactive(&rects, (402.0, 200.0), false, false));
        // Answer card text/body is click-through.
        assert!(!decide_interactive(&rects, (200.0, 200.0), false, true));
        // Empty window background is click-through.
        assert!(!decide_interactive(&rects, (200.0, 560.0), false, false));
    }

    #[test]
    fn no_overflow_keeps_only_pill_interactive() {
        let pill = r(8.0, 8.0, 404.0, 40.0);
        let rects = [pill];
        assert!(decide_interactive(&rects, (20.0, 20.0), false, false));
        // Where the scrollbar would sit if there were overflow: click-through.
        assert!(!decide_interactive(&rects, (402.0, 200.0), false, true));
        assert!(!decide_interactive(&rects, (200.0, 200.0), false, false));
    }

    #[test]
    fn answer_cleared_removes_scrollbar_rect() {
        let pill = r(8.0, 8.0, 404.0, 40.0);
        let with_scrollbar = [pill, r(397.0, 62.0, 12.0, 448.0)];
        assert!(decide_interactive(
            &with_scrollbar,
            (402.0, 200.0),
            false,
            false
        ));
        let cleared = [pill];
        assert!(!decide_interactive(&cleared, (402.0, 200.0), false, true));
    }

    #[test]
    fn held_button_keeps_scrollbar_drag_interactive_until_release() {
        let pill = r(8.0, 8.0, 404.0, 40.0);
        let scrollbar = r(397.0, 62.0, 12.0, 448.0);
        let rects = [pill, scrollbar];
        // Drag started on the scrollbar thumb and cursor drifts onto the card text or outside.
        assert!(decide_interactive(&rects, (200.0, 200.0), true, true));
        // Released: back to click-through over the card text.
        assert!(!decide_interactive(&rects, (200.0, 200.0), false, true));
    }

    #[test]
    fn negative_cursor_coordinates_are_click_through() {
        let rects = [r(0.0, 0.0, 100.0, 100.0)];
        assert!(!decide_interactive(&rects, (-5.0, -5.0), false, false));
    }

    #[test]
    fn gap_empty_is_false_because_failsafe_is_interactive() {
        assert!(!has_see_through_gap(&[], 420.0, 600.0));
    }

    #[test]
    fn gap_full_coverage_is_false() {
        let rects = [r(0.0, 0.0, 420.0, 300.0), r(0.0, 300.0, 420.0, 300.0)];
        assert!(!has_see_through_gap(&rects, 420.0, 600.0));
    }

    #[test]
    fn gap_uncovered_area_is_true() {
        let rects = [r(8.0, 8.0, 404.0, 40.0), r(397.0, 62.0, 12.0, 448.0)];
        assert!(has_see_through_gap(&rects, 420.0, 600.0));
    }
}
