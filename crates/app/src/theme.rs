//! Colors (GitHub Dark Default palette) and sizes.

use gpui::{Rgba, rgb};

pub fn bg() -> Rgba {
    rgb(0x0d1117)
}
pub fn panel() -> Rgba {
    rgb(0x161b22)
}
pub fn raised() -> Rgba {
    rgb(0x21262d)
}
pub fn border() -> Rgba {
    rgb(0x30363d)
}
pub fn text() -> Rgba {
    rgb(0xe6edf3)
}
pub fn muted() -> Rgba {
    rgb(0x8b949e)
}
pub fn accent() -> Rgba {
    rgb(0x2f81f7)
}
pub fn agent() -> Rgba {
    rgb(0xa371f7)
}
pub fn danger() -> Rgba {
    rgb(0xf85149)
}
pub fn key() -> Rgba {
    rgb(0xd29922)
}
pub fn wire() -> Rgba {
    rgb(0x6e7681)
}

/// Header color per node category, so the graph reads at a glance.
pub fn category(cat: &str) -> Rgba {
    match cat {
        "Input" => rgb(0x1f6feb),
        "Filter" => rgb(0x8957e5),
        "Composite" => rgb(0x238636),
        "Color" => rgb(0xbf8700),
        "Mask" => rgb(0x6e7681),
        "Transform" => rgb(0x1b7c83),
        "Output" => rgb(0xda3633),
        _ => rgb(0x30363d),
    }
}

pub const LEFT_W: f32 = 220.0;
pub const RIGHT_W: f32 = 300.0;
pub const TIMELINE_H: f32 = 150.0;
pub const NODE_W: f32 = 180.0;
pub const HEADER_H: f32 = 28.0;
pub const PORT_ROW: f32 = 22.0;
