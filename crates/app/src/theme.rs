//! Grayscale theme: Radix Colors "gray" dark scale (v3), and Raycast icons.
//! Steps follow Radix usage: 1-2 backgrounds, 3-5 component backgrounds,
//! 6-8 borders, 9-10 solid, 11 low-contrast text, 12 high-contrast text.

use gpui::{Rgba, Svg, prelude::*, px, rgb, svg};

pub fn gray(step: u8) -> Rgba {
    rgb(match step {
        1 => 0x111111,
        2 => 0x191919,
        3 => 0x222222,
        4 => 0x2a2a2a,
        5 => 0x313131,
        6 => 0x3a3a3a,
        7 => 0x484848,
        8 => 0x606060,
        9 => 0x6e6e6e,
        10 => 0x7b7b7b,
        11 => 0xb4b4b4,
        _ => 0xeeeeee,
    })
}

pub fn app_bg() -> Rgba {
    gray(1)
}
pub fn wire() -> Rgba {
    gray(8)
}
pub fn muted() -> Rgba {
    gray(11)
}
pub fn text() -> Rgba {
    gray(12)
}

/// A Raycast icon from the embedded set, tinted with `color`.
pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    svg().path(format!("icons/rc/{name}.svg")).size(px(size)).flex_none().text_color(color)
}

/// A component-library icon for a Raycast icon name.
pub fn ricon(name: &str) -> gpui_component::Icon {
    gpui_component::Icon::empty().path(format!("icons/rc/{name}.svg"))
}

/// Icon for a node kind (library, graph headers, layers, timeline).
pub fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "image" => "image",
        "mesh3d" => "box",
        "light3d" => "light",
        "render3d" => "camera",
        "image_sequence" => "film",
        "video" => "video",
        "svg" | "shape" | "gradient" => "swatch",
        "transform" => "arrows_expand",
        "levels" | "curves" | "exposure" | "hue_saturation" | "invert" | "chroma_key" | "shuffle" | "premultiply" | "unpremultiply" | "matte" => "swatch",
        "noise" | "distort" => "wand",
        "drop_shadow" => "layers",
        "solid" => "solid",
        "text" => "text",
        "blur" | "glow" | "sharpen" => "droplets",
        "merge" => "layers",
        "viewer" => "eye",
        "strip" => "strip",
        "stack" => "stack",
        "crop" => "crop",
        "export" => "download",
        k if k.contains("mask") => "mask",
        _ => "wand",
    }
}

pub const LEFT_W: f32 = 232.0;
pub const RIGHT_W: f32 = 296.0;
pub const TIMELINE_H: f32 = 220.0;
pub const NODE_W: f32 = 172.0;
pub const HEADER_H: f32 = 30.0;
pub const PORT_ROW: f32 = 22.0;
