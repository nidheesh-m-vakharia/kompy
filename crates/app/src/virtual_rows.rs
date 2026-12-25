//! Windowing for long lists: only rows inside the scrolled viewport (plus a
//! little overscan) become elements; spacers stand in for the rest. Keeps a
//! 500-layer project as cheap to draw as a 20-layer one.

use std::ops::Range;

use gpui::{ScrollHandle, div, prelude::*, px};

pub struct Visible {
    pub range: Range<usize>,
    /// Heights of the spacers above and below the visible rows.
    pub top: f32,
    pub bottom: f32,
}

/// Which rows of `heights` intersect the viewport of `scroll`.
pub fn visible(heights: &[f32], scroll: &ScrollHandle, overscan: usize) -> Visible {
    let viewport = f32::from(scroll.bounds().size.height);
    let offset = -f32::from(scroll.offset().y);
    // Before the first layout the viewport is unknown: assume a tall one.
    let viewport = if viewport < 1.0 { 1200.0 } else { viewport };
    window(heights, offset, viewport, overscan)
}

pub fn window(heights: &[f32], offset: f32, viewport: f32, overscan: usize) -> Visible {
    let mut y = 0.0;
    let mut first = heights.len();
    let mut last = heights.len();
    for (i, h) in heights.iter().enumerate() {
        if first == heights.len() && y + h > offset {
            first = i;
        }
        if y > offset + viewport {
            last = i;
            break;
        }
        y += h;
    }
    let start = first.saturating_sub(overscan).min(heights.len());
    let end = (last + overscan).min(heights.len()).max(start);
    let top: f32 = heights[..start].iter().sum();
    let bottom: f32 = heights[end..].iter().sum();
    Visible { range: start..end, top, bottom }
}

pub fn spacer(h: f32) -> gpui::Div {
    div().h(px(h)).flex_none()
}

#[cfg(test)]
mod tests {
    use super::window;

    #[test]
    fn windows_the_visible_rows() {
        let h = vec![10.0; 100];
        let v = window(&h, 250.0, 100.0, 2);
        assert_eq!(v.range, 23..38);
        assert_eq!(v.top, 230.0);
        assert_eq!(v.bottom, 620.0);
        assert_eq!(v.top + v.bottom + (v.range.len() as f32) * 10.0, 1000.0);
        let all = window(&h, 0.0, 5000.0, 2);
        assert_eq!(all.range, 0..100);
        let empty = window(&[], 0.0, 100.0, 2);
        assert_eq!(empty.range, 0..0);
    }
}
