use std::path::Path;

use anyhow::{Context, Result};

/// How stored values map to linear light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transfer {
    Srgb,
    Linear,
}

/// An RGBA float image, row-major, top row first.
#[derive(Clone, Debug)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<f32>,
}

impl Pixels {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![0.0; (width * height * 4) as usize] }
    }

    pub fn pixel(&self, x: u32, y: u32) -> [f32; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    /// Quantizes to 8 bits per channel. Pixels must already be in the
    /// file's encoding (the renderer's GPU output transform does that).
    pub fn to_rgba8(&self) -> image::RgbaImage {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        image::RgbaImage::from_raw(self.width, self.height, self.data.iter().map(|v| q(*v)).collect()).unwrap()
    }

    /// Quantizes to 16 bits per channel; see `to_rgba8`.
    pub fn to_rgba16(&self) -> image::ImageBuffer<image::Rgba<u16>, Vec<u16>> {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
        image::ImageBuffer::from_raw(self.width, self.height, self.data.iter().map(|v| q(*v)).collect()).unwrap()
    }

    /// Writes a 16-bit PNG. Pixels must be sRGB-encoded, straight alpha.
    pub fn save_png(&self, path: &Path) -> Result<()> {
        self.to_rgba16().save(path).with_context(|| format!("writing {}", path.display()))
    }
}

pub fn encode_srgb(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    if x <= 0.0031308 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 }
}

pub fn decode_srgb(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

/// Decodes an image file to straight-alpha RGBA in its stored encoding (not
/// linearized). Also returns the transfer the file most likely uses.
pub fn read_image(path: &Path) -> Result<(Pixels, Transfer)> {
    let img = image::ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .decode()
        .with_context(|| format!("decoding {}", path.display()))?;
    let transfer = match img {
        image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_) => Transfer::Linear,
        _ => Transfer::Srgb,
    };
    let rgba = img.to_rgba32f();
    Ok((Pixels { width: rgba.width(), height: rgba.height(), data: rgba.into_raw() }, transfer))
}

/// File extensions Kompy reads as still images.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "tif", "tiff", "webp", "gif", "bmp", "exr"];

pub fn is_image(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Pixel size of an image file, read from its header.
pub fn dimensions(path: &Path) -> Result<(u32, u32)> {
    image::image_dimensions(path).with_context(|| format!("reading size of {}", path.display()))
}
