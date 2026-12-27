use std::path::Path;

use anyhow::{Context, Result};
use image::ImageDecoder;
use kompy_core::color::{ColorSpace, Detected};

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
/// linearized), with the color space the file says it is in: float images
/// (EXR) from their `chromaticities`, others from their ICC profile.
pub fn read_image(path: &Path) -> Result<(Pixels, Detected)> {
    let mut decoder = image::ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .into_decoder()
        .with_context(|| format!("decoding {}", path.display()))?;
    let icc = decoder.icc_profile().ok().flatten();
    let img = image::DynamicImage::from_decoder(decoder).with_context(|| format!("decoding {}", path.display()))?;
    let color = match img {
        image::DynamicImage::ImageRgb32F(_) | image::DynamicImage::ImageRgba32F(_) => ColorSpace::detect_linear(exr_primaries(path)),
        _ => ColorSpace::detect_still(icc.as_deref().and_then(icc_description).as_deref()),
    };
    let rgba = img.to_rgba32f();
    Ok((Pixels { width: rgba.width(), height: rgba.height(), data: rgba.into_raw() }, color))
}

/// The color space of an image file, from its header (no pixel decode).
pub fn color_of(path: &Path) -> Result<Detected> {
    let mut decoder = image::ImageReader::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .with_guessed_format()?
        .into_decoder()
        .with_context(|| format!("reading {}", path.display()))?;
    let float = matches!(decoder.color_type(), image::ColorType::Rgb32F | image::ColorType::Rgba32F);
    Ok(if float {
        ColorSpace::detect_linear(exr_primaries(path))
    } else {
        let icc = decoder.icc_profile().ok().flatten();
        ColorSpace::detect_still(icc.as_deref().and_then(icc_description).as_deref())
    })
}

/// An OpenEXR file's `chromaticities` primaries (red, green, blue xy).
fn exr_primaries(path: &Path) -> Option<[[f64; 2]; 3]> {
    let meta = exr::meta::MetaData::read_from_file(path, false).ok()?;
    let c = meta.headers.first()?.shared_attributes.chromaticities?;
    let xy = |v: exr::math::Vec2<f32>| [v.0 as f64, v.1 as f64];
    Some([xy(c.red), xy(c.green), xy(c.blue)])
}

/// The description of an ICC profile (`desc` tag, v2 text or v4 mluc).
fn icc_description(icc: &[u8]) -> Option<String> {
    let u32_at = |o: usize| icc.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let count = u32_at(128)?;
    let (offset, size) = (0..count.min(256)).find_map(|i| {
        let e = 132 + i * 12;
        (icc.get(e..e + 4)? == b"desc").then(|| Some((u32_at(e + 4)?, u32_at(e + 8)?)))?
    })?;
    let tag = icc.get(offset..offset + size)?;
    match tag.get(0..4)? {
        b"desc" => {
            let n = u32_at(offset + 8)?;
            let text = tag.get(12..12 + n)?;
            Some(String::from_utf8_lossy(text).trim_end_matches('\0').to_string())
        }
        b"mluc" => {
            // First record: length and offset of UTF-16BE text.
            let (len, at) = (u32_at(offset + 20)?, u32_at(offset + 24)?);
            let units: Vec<u16> = tag.get(at..at + len)?.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            Some(String::from_utf16_lossy(&units))
        }
        _ => None,
    }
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
