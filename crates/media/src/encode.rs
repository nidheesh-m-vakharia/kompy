//! Export: validation, encoder detection and the encode loop.
//!
//! Video goes to an external `ffmpeg` process as raw RGBA over stdin (no temp
//! files). Stills and image sequences are written in-process (PNG, JPEG,
//! TIFF, WebP via `image`; OpenEXR via `exr`); GIF goes through ffmpeg's
//! palette filters. Frames come from a caller-supplied closure, so this crate
//! needs no GPU: the caller renders and reads back in the encoding asked for.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use kompy_core::Rational;
use serde::{Deserialize, Serialize};

use crate::Pixels;

/// The `ffmpeg` binary: `KOMPY_FFMPEG` if set, else `ffmpeg` on PATH.
pub fn ffmpeg_bin() -> String {
    std::env::var("KOMPY_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Codec {
    H264,
    H265,
    Av1,
    Vp9,
    #[serde(rename = "prores_422")]
    ProRes422,
    #[serde(rename = "prores_422_hq")]
    ProRes422Hq,
    #[serde(rename = "prores_4444")]
    ProRes4444,
    DnxhrLb,
    DnxhrSq,
    DnxhrHq,
    DnxhrHqx,
    #[serde(rename = "dnxhr_444")]
    Dnxhr444,
    Png,
    Jpeg,
    Tiff,
    Exr,
    Webp,
    Gif,
}

pub const ALL_CODECS: &[Codec] = &[
    Codec::H264,
    Codec::H265,
    Codec::Av1,
    Codec::Vp9,
    Codec::ProRes422,
    Codec::ProRes422Hq,
    Codec::ProRes4444,
    Codec::DnxhrLb,
    Codec::DnxhrSq,
    Codec::DnxhrHq,
    Codec::DnxhrHqx,
    Codec::Dnxhr444,
    Codec::Png,
    Codec::Jpeg,
    Codec::Tiff,
    Codec::Exr,
    Codec::Webp,
    Codec::Gif,
];

impl Codec {
    pub fn name(self) -> String {
        serde_json::to_value(self).unwrap().as_str().unwrap().to_string()
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        serde_json::from_value(serde_json::Value::String(s.to_ascii_lowercase())).map_err(|_| {
            format!("unknown codec {s:?}; valid codecs: {}", ALL_CODECS.iter().map(|c| c.name()).collect::<Vec<_>>().join(", "))
        })
    }

    pub fn is_still(self) -> bool {
        matches!(self, Codec::Png | Codec::Jpeg | Codec::Tiff | Codec::Exr | Codec::Webp)
    }

    fn is_prores(self) -> bool {
        matches!(self, Codec::ProRes422 | Codec::ProRes422Hq | Codec::ProRes4444)
    }

    fn is_dnxhr(self) -> bool {
        matches!(self, Codec::DnxhrLb | Codec::DnxhrSq | Codec::DnxhrHq | Codec::DnxhrHqx | Codec::Dnxhr444)
    }

    /// ffmpeg encoders that can produce this codec, best first.
    pub fn encoders(self) -> &'static [&'static str] {
        match self {
            Codec::H264 => &["h264_videotoolbox", "libx264"],
            Codec::H265 => &["hevc_videotoolbox", "libx265"],
            Codec::Av1 => &["libsvtav1", "libaom-av1", "av1_videotoolbox"],
            Codec::Vp9 => &["libvpx-vp9"],
            Codec::ProRes422 | Codec::ProRes422Hq | Codec::ProRes4444 => &["prores_ks", "prores_videotoolbox"],
            Codec::DnxhrLb | Codec::DnxhrSq | Codec::DnxhrHq | Codec::DnxhrHqx | Codec::Dnxhr444 => &["dnxhd"],
            Codec::Gif => &["gif"],
            // Written in-process.
            Codec::Png | Codec::Jpeg | Codec::Tiff | Codec::Exr | Codec::Webp => &[],
        }
    }

    /// Bit depths this codec can carry.
    fn depths(self) -> &'static [u8] {
        match self {
            Codec::H264 | Codec::Av1 => &[8, 10],
            Codec::H265 | Codec::Vp9 => &[8, 10, 12],
            Codec::ProRes422 | Codec::ProRes422Hq | Codec::ProRes4444 => &[10, 12],
            Codec::DnxhrLb | Codec::DnxhrSq | Codec::DnxhrHq => &[8],
            Codec::DnxhrHqx | Codec::Dnxhr444 => &[10],
            Codec::Png | Codec::Tiff => &[8, 16],
            Codec::Exr => &[16, 32],
            Codec::Jpeg | Codec::Webp | Codec::Gif => &[8],
        }
    }

    fn default_depth(self) -> u8 {
        self.depths()[0]
    }

    fn supports_alpha(self) -> bool {
        matches!(
            self,
            Codec::H265 | Codec::Vp9 | Codec::ProRes4444 | Codec::Png | Codec::Tiff | Codec::Exr | Codec::Webp | Codec::Gif
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chroma {
    #[serde(rename = "420")]
    C420,
    #[serde(rename = "422")]
    C422,
    #[serde(rename = "444")]
    C444,
}

impl Chroma {
    fn tag(self) -> &'static str {
        match self {
            Chroma::C420 => "420",
            Chroma::C422 => "422",
            Chroma::C444 => "444",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Container {
    Mp4,
    Mov,
    Mkv,
    Webm,
    Gif,
    /// One still image, or a numbered sequence when the name contains `#`
    /// or a printf pattern like `%04d`.
    Image,
}

impl Container {
    /// The container implied by an output file name.
    pub fn from_path(p: &Path) -> Option<Self> {
        let ext = p.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "mp4" | "m4v" => Container::Mp4,
            "mov" => Container::Mov,
            "mkv" => Container::Mkv,
            "webm" => Container::Webm,
            "gif" => Container::Gif,
            "png" | "jpg" | "jpeg" | "tif" | "tiff" | "exr" | "webp" => Container::Image,
            _ => return None,
        })
    }
}

/// How the caller must encode the frames it hands to the encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameEncoding {
    /// sRGB-encoded, straight alpha: still images and GIF.
    SrgbStraight,
    /// BT.709-encoded, straight alpha: video codecs.
    Bt709Straight,
    /// Linear light, premultiplied: OpenEXR.
    LinearPremultiplied,
}

/// Everything an export needs. Unset fields take codec/project defaults.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportSettings {
    pub output: PathBuf,
    pub codec: Codec,
    /// First frame (project frames, inclusive).
    pub start: i64,
    /// End frame (exclusive).
    pub end: i64,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// Output frame rate; defaults to the project's.
    #[serde(default)]
    pub frame_rate: Option<Rational>,
    /// 0-100, higher is better. Ignored when `bitrate_kbps` is set.
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub bit_depth: Option<u8>,
    #[serde(default)]
    pub chroma: Option<Chroma>,
    #[serde(default)]
    pub alpha: bool,
    /// Prefer hardware (VideoToolbox) encoders when one fits.
    #[serde(default = "yes")]
    pub hardware: bool,
    /// Copy audio from this media file (re-encoded to the container's codec),
    /// starting at `audio_offset_seconds` into the file.
    #[serde(default)]
    pub audio_from: Option<PathBuf>,
    #[serde(default)]
    pub audio_offset_seconds: f64,
}

fn yes() -> bool {
    true
}

/// Project facts validation needs.
#[derive(Clone, Copy, Debug)]
pub struct ProjectFormat {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    pub duration: u32,
}

/// Settings with every default filled in.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub settings: ExportSettings,
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    pub depth: u8,
    pub chroma: Chroma,
    pub container: Container,
    /// The ffmpeg encoder chosen (empty for in-process stills).
    pub encoder: String,
    pub frame_encoding: FrameEncoding,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    pub message: String,
    pub fix: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} Fix: {}", self.message, self.fix)
    }
}

/// Encoders the local ffmpeg offers.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Encoders {
    pub ffmpeg: Option<String>,
    pub available: BTreeSet<String>,
}

impl Encoders {
    /// Parses `ffmpeg -hide_banner -encoders`. No ffmpeg means no video export,
    /// but stills still work.
    pub fn detect() -> Self {
        let out = Command::new(ffmpeg_bin()).args(["-hide_banner", "-encoders"]).stderr(Stdio::null()).output();
        let Ok(out) = out else { return Self::default() };
        if !out.status.success() {
            return Self::default();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let available = text
            .lines()
            .filter_map(|l| {
                let mut parts = l.split_whitespace();
                let flags = parts.next()?;
                let name = parts.next()?;
                (flags.len() == 6 && flags.starts_with(['V', 'A'])).then(|| name.to_string())
            })
            .collect();
        let version = Command::new(ffmpeg_bin())
            .arg("-version")
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().next().map(String::from));
        Self { ffmpeg: version, available }
    }

    pub fn has(&self, name: &str) -> bool {
        self.available.contains(name)
    }

    /// Codecs this machine can export, each with the encoder that would run.
    pub fn summary(&self) -> Vec<(Codec, Option<String>)> {
        ALL_CODECS
            .iter()
            .map(|c| {
                let enc = if c.is_still() {
                    Some("built-in".to_string())
                } else {
                    c.encoders().iter().find(|e| self.has(e)).map(|e| e.to_string())
                };
                (*c, enc)
            })
            .collect()
    }
}

fn is_sequence(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.contains('#') || s.contains("%0") || s.contains("%d")
}

/// Fills defaults and checks every setting. Returns all problems at once
/// (empty means the export can start) along with the resolved settings.
pub fn validate(s: &ExportSettings, project: ProjectFormat, encoders: &Encoders) -> (Resolved, Vec<Problem>) {
    let mut problems = Vec::new();
    let mut bad = |message: String, fix: String| problems.push(Problem { message, fix });
    let codec = s.codec;
    let width = s.width.unwrap_or(project.width);
    let height = s.height.unwrap_or(project.height);
    let frame_rate = s.frame_rate.unwrap_or(project.frame_rate);
    let depth = s.bit_depth.unwrap_or(codec.default_depth());
    let chroma = s.chroma.unwrap_or(match codec {
        Codec::ProRes4444 | Codec::Dnxhr444 => Chroma::C444,
        c if c.is_prores() || c.is_dnxhr() => Chroma::C422,
        _ => Chroma::C420,
    });
    let container = Container::from_path(&s.output);

    // Range and format.
    if s.end <= s.start {
        bad(format!("frame range {}..{} is empty.", s.start, s.end), "set end greater than start (end is exclusive).".into());
    }
    if s.start < 0 || s.end > project.duration as i64 {
        bad(
            format!("frame range {}..{} is outside the project (0..{}).", s.start, s.end, project.duration),
            format!("use a range within 0..{}.", project.duration),
        );
    }
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bad(format!("size {width}x{height} is invalid."), "use 1..=16384 for width and height.".into());
    }
    if !frame_rate.is_valid() {
        bad(format!("frame rate {frame_rate} is invalid."), "use a positive rational such as 24000/1001 or 30/1.".into());
    }

    // Container.
    let expect_container = match container {
        None => {
            bad(
                format!("output {:?} has no recognized extension.", s.output.display().to_string()),
                "end the name with .mp4, .mov, .mkv, .webm, .gif, .png, .jpg, .tif, .exr or .webp.".into(),
            );
            None
        }
        Some(c) => Some(c),
    };
    if let Some(c) = expect_container {
        let ok = match codec {
            Codec::H264 | Codec::H265 => matches!(c, Container::Mp4 | Container::Mov | Container::Mkv),
            Codec::Av1 => matches!(c, Container::Mp4 | Container::Mkv | Container::Webm),
            Codec::Vp9 => matches!(c, Container::Mp4 | Container::Mkv | Container::Webm),
            c2 if c2.is_prores() => matches!(c, Container::Mov | Container::Mkv),
            c2 if c2.is_dnxhr() => matches!(c, Container::Mov | Container::Mkv),
            Codec::Gif => c == Container::Gif,
            _ => c == Container::Image,
        };
        if !ok {
            let valid = match codec {
                Codec::H264 | Codec::H265 => ".mp4, .mov or .mkv",
                Codec::Av1 | Codec::Vp9 => ".mp4, .mkv or .webm",
                Codec::Gif => ".gif",
                c2 if c2.is_prores() || c2.is_dnxhr() => ".mov or .mkv",
                Codec::Png => ".png",
                Codec::Jpeg => ".jpg",
                Codec::Tiff => ".tif",
                Codec::Exr => ".exr",
                _ => ".webp",
            };
            bad(format!("{} cannot be written to {:?}.", codec.name(), c), format!("name the output with {valid}."));
        }
        if c == Container::Image && codec.is_still() && s.end - s.start > 1 && !is_sequence(&s.output) {
            bad(
                format!("exporting {} frames as {} needs a numbered file name.", s.end - s.start, codec.name()),
                "put # or %04d in the name, e.g. frame_####.png, or export a single frame.".into(),
            );
        }
    }

    // Encoder availability.
    let encoder = if codec.is_still() {
        String::new()
    } else if encoders.ffmpeg.is_none() {
        bad(
            format!("{} export needs ffmpeg, which was not found.", codec.name()),
            "install ffmpeg (e.g. brew install ffmpeg) or set KOMPY_FFMPEG to its path.".into(),
        );
        String::new()
    } else {
        let usable: Vec<&str> = codec
            .encoders()
            .iter()
            .copied()
            .filter(|e| encoders.has(e))
            .filter(|e| s.hardware || !e.contains("videotoolbox"))
            .filter(|e| encoder_fits(e, codec, depth, chroma, s.alpha))
            .collect();
        match usable.first() {
            Some(e) => e.to_string(),
            None => {
                bad(
                    format!(
                        "no installed ffmpeg encoder can write {} at {depth}-bit {}{}. Looked for: {}.",
                        codec.name(),
                        chroma.tag(),
                        if s.alpha { " with alpha" } else { "" },
                        codec.encoders().join(", ")
                    ),
                    "install an ffmpeg build with one of those encoders, or change bit depth, chroma or alpha.".into(),
                );
                String::new()
            }
        }
    };

    // Depth.
    if !codec.depths().contains(&depth) {
        bad(
            format!("{} does not support {depth}-bit.", codec.name()),
            format!("use bit depth {}.", codec.depths().iter().map(|d| d.to_string()).collect::<Vec<_>>().join(" or ")),
        );
    }

    // Alpha.
    if s.alpha && !codec.supports_alpha() {
        let fix = match codec {
            Codec::H264 | Codec::Av1 => "use prores_4444 in .mov, vp9 in .webm, or h265 in .mov (VideoToolbox)",
            c if c.is_prores() => "use prores_4444",
            c if c.is_dnxhr() => "use prores_4444 in .mov",
            Codec::Jpeg => "use png, tiff, webp or exr",
            _ => "turn alpha off",
        };
        bad(format!("{} does not carry alpha.", codec.name()), format!("{fix}, or turn alpha off."));
    }
    if s.alpha && codec == Codec::Vp9 && container != Some(Container::Webm) {
        bad("VP9 alpha is only kept in WebM files.".into(), "name the output .webm.".into());
    }
    if s.alpha && codec == Codec::H265 && (!encoders.has("hevc_videotoolbox") || container != Some(Container::Mov)) {
        bad(
            "H.265 with alpha needs the hevc_videotoolbox encoder and a .mov file.".into(),
            "use a .mov output on macOS with VideoToolbox, or use prores_4444.".into(),
        );
    }

    // Chroma.
    if !codec.is_still() && codec != Codec::Gif {
        let allowed: &[Chroma] = match codec {
            Codec::Av1 => &[Chroma::C420],
            Codec::ProRes4444 | Codec::Dnxhr444 => &[Chroma::C444],
            c if c.is_prores() || c.is_dnxhr() => &[Chroma::C422],
            _ => &[Chroma::C420, Chroma::C422, Chroma::C444],
        };
        if !allowed.contains(&chroma) {
            bad(
                format!("{} does not support {} chroma.", codec.name(), chroma.tag()),
                format!("use chroma {}.", allowed.iter().map(|c| c.tag()).collect::<Vec<_>>().join(" or ")),
            );
        }
        if chroma == Chroma::C420 && (width % 2 == 1 || height % 2 == 1) {
            bad(
                format!("{width}x{height} has an odd side, which 4:2:0 chroma cannot encode."),
                format!("use an even size such as {}x{}, or chroma 444.", width + width % 2, height + height % 2),
            );
        }
        if chroma == Chroma::C422 && width % 2 == 1 {
            bad(format!("width {width} is odd, which 4:2:2 chroma cannot encode."), format!("use width {}.", width + 1));
        }
        if codec.is_dnxhr() && (width < 256 || height < 120) {
            bad(format!("DNxHR needs at least 256x120; got {width}x{height}."), "export at 256x120 or larger.".into());
        }
    }
    if let Some(q) = s.quality
        && q > 100
    {
        bad(format!("quality {q} is out of range."), "use 0-100 (higher is better).".into());
    }
    if let Some(a) = &s.audio_from {
        if !a.exists() {
            bad(format!("audio source {} does not exist.", a.display()), "pick an existing media file.".into());
        }
        if codec.is_still() || codec == Codec::Gif {
            bad(format!("{} cannot carry audio.", codec.name()), "export a video codec, or drop the audio source.".into());
        }
    }
    if let Some(parent) = s.output.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        bad(format!("output folder {} does not exist.", parent.display()), "create it or choose another folder.".into());
    }

    let frame_encoding = match codec {
        Codec::Exr => FrameEncoding::LinearPremultiplied,
        c if c.is_still() || c == Codec::Gif => FrameEncoding::SrgbStraight,
        _ => FrameEncoding::Bt709Straight,
    };
    let resolved = Resolved {
        settings: s.clone(),
        width,
        height,
        frame_rate,
        depth,
        chroma,
        container: container.unwrap_or(Container::Mov),
        encoder,
        frame_encoding,
    };
    (resolved, problems)
}

/// Whether an encoder can do this depth/chroma/alpha combination.
fn encoder_fits(encoder: &str, codec: Codec, depth: u8, chroma: Chroma, alpha: bool) -> bool {
    match encoder {
        "h264_videotoolbox" => depth == 8 && chroma == Chroma::C420,
        "hevc_videotoolbox" => depth <= 10 && chroma == Chroma::C420,
        "libx265" => !alpha,
        "libsvtav1" => chroma == Chroma::C420,
        "av1_videotoolbox" => depth <= 10 && chroma == Chroma::C420,
        // prores_ks handles alpha and every profile; VideoToolbox is a
        // fallback without alpha.
        "prores_videotoolbox" => !alpha,
        _ => {
            let _ = codec;
            true
        }
    }
}

fn pix_fmt(r: &Resolved) -> String {
    let alpha = r.settings.alpha;
    let c = r.chroma.tag();
    match r.settings.codec {
        Codec::ProRes4444 => if alpha { "yuva444p10le" } else { "yuv444p10le" }.into(),
        c2 if c2.is_prores() => "yuv422p10le".into(),
        Codec::DnxhrHqx => "yuv422p10le".into(),
        Codec::Dnxhr444 => "yuv444p10le".into(),
        c2 if c2.is_dnxhr() => "yuv422p".into(),
        Codec::Vp9 if alpha => "yuva420p".into(),
        Codec::H265 if alpha => "bgra".into(),
        _ if r.encoder.contains("videotoolbox") && r.depth == 10 => "p010le".into(),
        _ if r.encoder.contains("videotoolbox") => "nv12".into(),
        _ => match r.depth {
            8 => format!("yuv{c}p"),
            d => format!("yuv{c}p{d}le"),
        },
    }
}

/// ffmpeg arguments for a video/GIF export reading raw `rgba64le` frames of
/// `in_w`x`in_h` from stdin.
pub fn ffmpeg_args(r: &Resolved, in_w: u32, in_h: u32) -> Vec<String> {
    let s = &r.settings;
    let fps = format!("{}/{}", r.frame_rate.num, r.frame_rate.den);
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin", "-y"].iter().map(|x| x.to_string()).collect();
    a.extend(["-f", "rawvideo", "-pix_fmt", "rgba64le", "-s", &format!("{in_w}x{in_h}"), "-r", &fps, "-i", "-"].map(String::from));
    if let Some(audio) = &s.audio_from {
        a.extend(["-ss".into(), format!("{:.6}", s.audio_offset_seconds.max(0.0)), "-i".into(), audio.display().to_string()]);
        a.extend(["-map", "0:v:0", "-map", "1:a:0?"].map(String::from));
    }
    if s.codec == Codec::Gif {
        let scale = format!("scale={}:{}:flags=lanczos", r.width, r.height);
        a.extend([
            "-vf".into(),
            format!("{scale},split[a][b];[a]palettegen=reserve_transparent=1:stats_mode=diff[p];[b][p]paletteuse=dither=sierra2_4a"),
        ]);
        a.push(s.output.display().to_string());
        return a;
    }
    // RGB (BT.709-encoded) -> YUV with the BT.709 matrix, limited range.
    let mut vf = format!("scale={}:{}:flags=lanczos:in_range=pc", r.width, r.height);
    if pix_fmt(r) != "bgra" {
        vf.push_str(":out_color_matrix=bt709:out_range=tv");
    }
    vf.push_str(&format!(",format={}", pix_fmt(r)));
    a.extend(["-vf".into(), vf]);
    a.extend(["-c:v".into(), r.encoder.clone()]);
    let q = s.quality.unwrap_or(75) as f64;
    match (r.encoder.as_str(), s.bitrate_kbps) {
        (_, Some(kbps)) if !s.codec.is_prores() && !s.codec.is_dnxhr() => a.extend(["-b:v".into(), format!("{kbps}k")]),
        (e, _) if e.contains("videotoolbox") && !s.codec.is_prores() => a.extend(["-q:v".into(), format!("{}", q.round().clamp(1.0, 100.0))]),
        ("libx264" | "libx265", _) => a.extend(["-crf".into(), format!("{}", (40.0 - q * 0.3).round().clamp(0.0, 51.0)), "-preset".into(), "medium".into()]),
        ("libsvtav1" | "libaom-av1", _) => a.extend(["-crf".into(), format!("{}", (55.0 - q * 0.45).round().clamp(0.0, 63.0))]),
        ("libvpx-vp9", _) => a.extend(["-crf".into(), format!("{}", (55.0 - q * 0.45).round().clamp(0.0, 63.0)), "-b:v".into(), "0".into()]),
        _ => {}
    }
    match s.codec {
        Codec::ProRes422 => a.extend(["-profile:v", "2"].map(String::from)),
        Codec::ProRes422Hq => a.extend(["-profile:v", "3"].map(String::from)),
        Codec::ProRes4444 => {
            a.extend(["-profile:v", "4"].map(String::from));
            if s.alpha && r.encoder == "prores_ks" {
                a.extend(["-alpha_bits", "16"].map(String::from));
            }
        }
        Codec::DnxhrLb => a.extend(["-profile:v", "dnxhr_lb"].map(String::from)),
        Codec::DnxhrSq => a.extend(["-profile:v", "dnxhr_sq"].map(String::from)),
        Codec::DnxhrHq => a.extend(["-profile:v", "dnxhr_hq"].map(String::from)),
        Codec::DnxhrHqx => a.extend(["-profile:v", "dnxhr_hqx"].map(String::from)),
        Codec::Dnxhr444 => a.extend(["-profile:v", "dnxhr_444"].map(String::from)),
        Codec::H265 if s.alpha => a.extend(["-alpha_quality", "0.9"].map(String::from)),
        Codec::Vp9 if s.alpha => a.extend(["-auto-alt-ref", "0"].map(String::from)),
        _ => {}
    }
    if matches!(s.codec, Codec::H265) && matches!(r.container, Container::Mp4 | Container::Mov) {
        a.extend(["-tag:v", "hvc1"].map(String::from));
    }
    if pix_fmt(r) != "bgra" {
        a.extend(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"].map(String::from));
        // Some encoders (VideoToolbox) drop the tags above; write them into
        // the bitstream's VUI too.
        let bsf = match s.codec {
            Codec::H264 => Some("h264_metadata"),
            Codec::H265 => Some("hevc_metadata"),
            _ => None,
        };
        if let Some(b) = bsf {
            a.extend([
                "-bsf:v".into(),
                format!("{b}=colour_primaries=1:transfer_characteristics=1:matrix_coefficients=1:video_full_range_flag=0"),
            ]);
        }
    }
    if s.audio_from.is_some() {
        let ac = if r.container == Container::Webm { "libopus" } else { "aac" };
        a.extend(["-c:a".into(), ac.into(), "-shortest".into()]);
    }
    if matches!(r.container, Container::Mp4 | Container::Mov) {
        a.extend(["-movflags", "+faststart"].map(String::from));
    }
    a.push(s.output.display().to_string());
    a
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Running,
    Done,
    Cancelled,
    Failed(String),
}

/// Shared progress for an export running on another thread.
#[derive(Clone)]
pub struct ExportJob {
    pub total: u64,
    pub done: Arc<AtomicU64>,
    pub cancel: Arc<AtomicBool>,
    pub state: Arc<parking_lot::Mutex<JobState>>,
    pub output: PathBuf,
}

impl ExportJob {
    pub fn new(total: u64, output: PathBuf) -> Self {
        Self {
            total,
            done: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            state: Arc::new(parking_lot::Mutex::new(JobState::Running)),
            output,
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total)
    }
}

/// Output frames for a resolved export: (output index, project frame).
/// Converts frame rates by nearest project frame.
pub fn frame_plan(r: &Resolved, project_rate: Rational) -> Vec<i64> {
    let s = &r.settings;
    if r.frame_rate == project_rate {
        return (s.start..s.end).collect();
    }
    let seconds = (s.end - s.start) as f64 / project_rate.as_f64();
    let count = (seconds * r.frame_rate.as_f64()).round().max(1.0) as i64;
    (0..count)
        .map(|k| s.start + ((k as f64 / r.frame_rate.as_f64()) * project_rate.as_f64()).round() as i64)
        .map(|f| f.min(s.end - 1))
        .collect()
}

/// Frame source: renders project frame `f` at resolution `scale` in `encoding`.
pub type FrameSource<'a> = dyn FnMut(i64, f32, FrameEncoding) -> Result<Pixels> + 'a;

/// Runs an export to completion, updating `job`. Call on a worker thread.
pub fn run(r: &Resolved, project: ProjectFormat, frames: &mut FrameSource, job: &ExportJob) -> Result<()> {
    let result = run_inner(r, project, frames, job);
    let state = match &result {
        _ if job.cancel.load(Ordering::Relaxed) => JobState::Cancelled,
        Ok(()) => JobState::Done,
        Err(e) => JobState::Failed(format!("{e:#}")),
    };
    if state != JobState::Done && !r.settings.codec.is_still() {
        let _ = std::fs::remove_file(&r.settings.output);
    }
    *job.state.lock() = state;
    result
}

fn run_inner(r: &Resolved, project: ProjectFormat, frames: &mut FrameSource, job: &ExportJob) -> Result<()> {
    let plan = frame_plan(r, project.frame_rate);
    // Render at the closest scale to the output size; ffmpeg's scaler (or
    // the still writer) makes the exact size.
    let scale = (r.width as f32 / project.width as f32).max(r.height as f32 / project.height as f32).min(1.0);
    if r.settings.codec.is_still() {
        for (i, f) in plan.iter().enumerate() {
            if job.cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            let px = frames(*f, scale, r.frame_encoding)?;
            let path = sequence_path(&r.settings.output, r.settings.start + i as i64);
            write_still(&px, r, &path)?;
            job.done.fetch_add(1, Ordering::Relaxed);
        }
        return Ok(());
    }
    let first = frames(plan[0], scale, r.frame_encoding)?;
    let (in_w, in_h) = (first.width, first.height);
    let mut child = Command::new(ffmpeg_bin())
        .args(ffmpeg_args(r, in_w, in_h))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", ffmpeg_bin()))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut buf = Vec::with_capacity((in_w * in_h * 8) as usize);
    let mut write_frame = |px: &Pixels, stdin: &mut std::process::ChildStdin| -> Result<()> {
        if px.width != in_w || px.height != in_h {
            bail!("frame size changed during export ({}x{} vs {in_w}x{in_h})", px.width, px.height);
        }
        buf.clear();
        for v in &px.data {
            buf.extend_from_slice(&((v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).to_le_bytes());
        }
        stdin.write_all(&buf).context("ffmpeg stopped reading frames")
    };
    let mut outcome = write_frame(&first, &mut stdin);
    if outcome.is_ok() {
        job.done.fetch_add(1, Ordering::Relaxed);
        for f in &plan[1..] {
            if job.cancel.load(Ordering::Relaxed) {
                outcome = Err(anyhow!("cancelled"));
                break;
            }
            match frames(*f, scale, r.frame_encoding).and_then(|px| write_frame(&px, &mut stdin)) {
                Ok(()) => {
                    job.done.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    outcome = Err(e);
                    break;
                }
            }
        }
    }
    drop(stdin);
    if outcome.is_err() {
        let _ = child.kill();
    }
    let out = child.wait_with_output()?;
    outcome?;
    if !out.status.success() {
        bail!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Expands `#` runs or a printf `%0Nd` pattern with the frame number.
pub fn sequence_path(p: &Path, frame: i64) -> PathBuf {
    let s = p.to_string_lossy().to_string();
    if let Some(start) = s.find('#') {
        let len = s[start..].chars().take_while(|c| *c == '#').count();
        return PathBuf::from(format!("{}{:0len$}{}", &s[..start], frame, &s[start + len..], len = len));
    }
    if let Some(start) = s.find('%') {
        let rest = &s[start + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if rest[digits.len()..].starts_with('d') {
            let width: usize = digits.trim_start_matches('0').parse().unwrap_or(0);
            return PathBuf::from(format!("{}{:0width$}{}", &s[..start], frame, &rest[digits.len() + 1..], width = width));
        }
    }
    p.to_path_buf()
}

fn write_still(px: &Pixels, r: &Resolved, path: &Path) -> Result<()> {
    let s = &r.settings;
    let sized = resize(px, r.width, r.height);
    match s.codec {
        Codec::Exr => {
            use exr::prelude::*;
            let (w, h) = (sized.width as usize, sized.height as usize);
            let data = &sized.data;
            let get = |p: Vec2<usize>| {
                let i = (p.1 * w + p.0) * 4;
                (data[i], data[i + 1], data[i + 2], data[i + 3])
            };
            // Pixels are Kompy's working space: tag them as ACEScg (AP1).
            let ap1 = exr::meta::attribute::Chromaticities {
                red: Vec2(0.713, 0.293),
                green: Vec2(0.165, 0.830),
                blue: Vec2(0.128, 0.044),
                white: Vec2(0.32168, 0.33767),
            };
            if r.depth == 16 {
                let get16 = |p: Vec2<usize>| {
                    let (r, g, b, a) = get(p);
                    (f16::from_f32(r), f16::from_f32(g), f16::from_f32(b), f16::from_f32(a))
                };
                let mut img = Image::from_channels((w, h), SpecificChannels::rgba(get16));
                img.attributes.chromaticities = Some(ap1);
                img.write().to_file(path)?;
            } else {
                let mut img = Image::from_channels((w, h), SpecificChannels::rgba(get));
                img.attributes.chromaticities = Some(ap1);
                img.write().to_file(path)?;
            }
        }
        Codec::Png | Codec::Tiff if r.depth == 16 => {
            let mut img = sized.to_rgba16();
            if !s.alpha {
                img.pixels_mut().for_each(|p| p.0[3] = 65535);
            }
            img.save(path).with_context(|| format!("writing {}", path.display()))?;
        }
        Codec::Jpeg => {
            let rgb = image::DynamicImage::ImageRgba8(sized.to_rgba8()).to_rgb8();
            let file = std::fs::File::create(path).with_context(|| format!("writing {}", path.display()))?;
            let q = s.quality.unwrap_or(90).clamp(1, 100);
            image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(file), q).encode_image(&rgb)?;
        }
        _ => {
            let mut img = sized.to_rgba8();
            if !s.alpha {
                img.pixels_mut().for_each(|p| p.0[3] = 255);
            }
            img.save(path).with_context(|| format!("writing {}", path.display()))?;
        }
    }
    Ok(())
}

/// Bilinear resize (used only when the export size differs from the render).
fn resize(px: &Pixels, w: u32, h: u32) -> Pixels {
    if px.width == w && px.height == h {
        return px.clone();
    }
    let mut out = Pixels::new(w, h);
    let (sx, sy) = (px.width as f32 / w as f32, px.height as f32 / h as f32);
    for y in 0..h {
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (px.width - 1) as f32);
            let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (px.height - 1) as f32);
            let (x0, y0) = (fx as u32, fy as u32);
            let (x1, y1) = ((x0 + 1).min(px.width - 1), (y0 + 1).min(px.height - 1));
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let (a, b, c, d) = (px.pixel(x0, y0), px.pixel(x1, y0), px.pixel(x0, y1), px.pixel(x1, y1));
            let i = ((y * w + x) * 4) as usize;
            for k in 0..4 {
                let top = a[k] + (b[k] - a[k]) * tx;
                let bot = c[k] + (d[k] - c[k]) * tx;
                out.data[i + k] = top + (bot - top) * ty;
            }
        }
    }
    out
}
