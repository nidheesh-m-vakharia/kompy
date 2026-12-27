//! Color spaces: Kompy works in one fixed space, scene-linear ACEScg (AP1
//! primaries, ACES white). Media is converted into it when decoded, and out
//! of it by the output format (Rec.709 for video, sRGB for stills and the
//! viewer, ACEScg for EXR). Nothing about this is configurable; inputs are
//! identified from their files (`ColorSpace::detect_*`). Media nodes can set
//! the input transfer (gamma or log curve) and the input gamut separately
//! (`Transfer::NAMED`, `Gamut::NAMED`), each falling back to the file.
//!
//! This module is the single source of truth: matrices are derived here
//! from published primaries and white points (Bradford adaptation to the
//! ACES white), and the renderer generates its WGSL color helpers from it.

/// CIE xy chromaticity.
type Xy = [f64; 2];
pub type Mat3 = [[f64; 3]; 3];

const D65: Xy = [0.3127, 0.3290];
const ACES_WHITE: Xy = [0.32168, 0.33767];

/// A set of RGB primaries and its white point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Gamut {
    Rec709,
    P3D65,
    Rec2020,
    Ap0,
    Ap1,
    ArriWideGamut3,
    ArriWideGamut4,
    SGamut3,
    SGamut3Cine,
    VGamut,
    CinemaGamut,
    RedWideGamut,
    DavinciWideGamut,
}

impl Gamut {
    pub const ALL: [Gamut; 13] = [
        Gamut::Rec709,
        Gamut::P3D65,
        Gamut::Rec2020,
        Gamut::Ap0,
        Gamut::Ap1,
        Gamut::ArriWideGamut3,
        Gamut::ArriWideGamut4,
        Gamut::SGamut3,
        Gamut::SGamut3Cine,
        Gamut::VGamut,
        Gamut::CinemaGamut,
        Gamut::RedWideGamut,
        Gamut::DavinciWideGamut,
    ];

    /// Red, green and blue primaries, then white.
    fn chromaticities(self) -> [Xy; 4] {
        match self {
            Gamut::Rec709 => [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06], D65],
            Gamut::P3D65 => [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], D65],
            Gamut::Rec2020 => [[0.708, 0.292], [0.170, 0.797], [0.131, 0.046], D65],
            Gamut::Ap0 => [[0.7347, 0.2653], [0.0, 1.0], [0.0001, -0.0770], ACES_WHITE],
            Gamut::Ap1 => [[0.713, 0.293], [0.165, 0.830], [0.128, 0.044], ACES_WHITE],
            Gamut::ArriWideGamut3 => [[0.6840, 0.3130], [0.2210, 0.8480], [0.0861, -0.1020], D65],
            Gamut::ArriWideGamut4 => [[0.7347, 0.2653], [0.1424, 0.8576], [0.0991, -0.0308], D65],
            Gamut::SGamut3 => [[0.730, 0.280], [0.140, 0.855], [0.100, -0.050], D65],
            Gamut::SGamut3Cine => [[0.766, 0.275], [0.225, 0.800], [0.089, -0.087], D65],
            Gamut::VGamut => [[0.730, 0.280], [0.165, 0.840], [0.100, -0.030], D65],
            Gamut::CinemaGamut => [[0.740, 0.270], [0.170, 1.140], [0.080, -0.100], D65],
            Gamut::RedWideGamut => [[0.780308, 0.304253], [0.121595, 1.493994], [0.095612, -0.084589], D65],
            Gamut::DavinciWideGamut => [[0.8000, 0.3130], [0.1682, 0.9877], [0.0790, -0.1155], D65],
        }
    }

    /// Param values of the media nodes' `input_gamut`, with labels.
    pub const NAMED: [(&'static str, &'static str, Gamut); 13] = [
        ("rec709", "Rec.709 / sRGB", Gamut::Rec709),
        ("p3_d65", "P3-D65 (Display P3)", Gamut::P3D65),
        ("rec2020", "Rec.2020", Gamut::Rec2020),
        ("aces_ap0", "ACES AP0 (ACES2065-1)", Gamut::Ap0),
        ("aces_ap1", "ACES AP1 (ACEScg)", Gamut::Ap1),
        ("arri_wide_gamut_3", "ARRI Wide Gamut 3", Gamut::ArriWideGamut3),
        ("arri_wide_gamut_4", "ARRI Wide Gamut 4", Gamut::ArriWideGamut4),
        ("sony_sgamut3", "Sony S-Gamut3", Gamut::SGamut3),
        ("sony_sgamut3_cine", "Sony S-Gamut3.Cine", Gamut::SGamut3Cine),
        ("panasonic_vgamut", "Panasonic V-Gamut", Gamut::VGamut),
        ("canon_cinema_gamut", "Canon Cinema Gamut", Gamut::CinemaGamut),
        ("red_wide_gamut", "RED Wide Gamut RGB", Gamut::RedWideGamut),
        ("davinci_wide_gamut", "DaVinci Wide Gamut", Gamut::DavinciWideGamut),
    ];

    pub fn named(name: &str) -> Option<Gamut> {
        Gamut::NAMED.iter().find(|(n, ..)| *n == name).map(|(.., g)| *g)
    }

    pub fn name(self) -> &'static str {
        Gamut::NAMED.iter().find(|(.., g)| *g == self).map_or("rec709", |(n, ..)| n)
    }

    /// RGB in this gamut -> ACEScg.
    pub fn to_working(self) -> Mat3 {
        let [r, g, b, w] = self.chromaticities();
        let to_xyz = rgb_to_xyz([r, g, b], w);
        let adapt = bradford(w, ACES_WHITE);
        let ap1 = Gamut::Ap1.chromaticities();
        let from_xyz = inverse(rgb_to_xyz([ap1[0], ap1[1], ap1[2]], ACES_WHITE));
        mul(from_xyz, mul(adapt, to_xyz))
    }

    /// ACEScg -> RGB in this gamut.
    pub fn from_working(self) -> Mat3 {
        inverse(self.to_working())
    }

    /// Closest gamut to the given primaries (xy, red green blue), if one is
    /// within `tol`.
    pub fn matching(primaries: [Xy; 3], tol: f64) -> Option<Gamut> {
        Gamut::ALL.into_iter().find(|g| {
            let c = g.chromaticities();
            (0..3).all(|i| (c[i][0] - primaries[i][0]).abs() < tol && (c[i][1] - primaries[i][1]).abs() < tol)
        })
    }
}

/// How code values map to scene-linear light.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Transfer {
    Linear,
    Srgb,
    /// Rec.709 / Rec.2020 SDR video as displayed: BT.1886, a pure 2.4 power.
    Gamma24,
    ArriLogC3,
    ArriLogC4,
    SonySLog3,
    PanasonicVLog,
    CanonLog3,
    RedLog3G10,
    AppleLog,
    DavinciIntermediate,
}

impl Transfer {
    pub const ALL: [Transfer; 11] = [
        Transfer::Linear,
        Transfer::Srgb,
        Transfer::Gamma24,
        Transfer::ArriLogC3,
        Transfer::ArriLogC4,
        Transfer::SonySLog3,
        Transfer::PanasonicVLog,
        Transfer::CanonLog3,
        Transfer::RedLog3G10,
        Transfer::AppleLog,
        Transfer::DavinciIntermediate,
    ];

    /// Param values of the media nodes' `input_transfer`, with labels.
    pub const NAMED: [(&'static str, &'static str, Transfer); 11] = [
        ("srgb", "sRGB", Transfer::Srgb),
        ("rec709", "Rec.709 / Rec.2020 (gamma 2.4)", Transfer::Gamma24),
        ("linear", "Linear", Transfer::Linear),
        ("arri_logc3", "ARRI LogC3", Transfer::ArriLogC3),
        ("arri_logc4", "ARRI LogC4", Transfer::ArriLogC4),
        ("sony_slog3", "Sony S-Log3", Transfer::SonySLog3),
        ("panasonic_vlog", "Panasonic V-Log", Transfer::PanasonicVLog),
        ("canon_log3", "Canon Log 3", Transfer::CanonLog3),
        ("red_log3g10", "RED Log3G10", Transfer::RedLog3G10),
        ("apple_log", "Apple Log", Transfer::AppleLog),
        ("davinci_intermediate", "DaVinci Intermediate", Transfer::DavinciIntermediate),
    ];

    pub fn named(name: &str) -> Option<Transfer> {
        Transfer::NAMED.iter().find(|(n, ..)| *n == name).map(|(.., t)| *t)
    }

    pub fn name(self) -> &'static str {
        Transfer::NAMED.iter().find(|(.., t)| *t == self).map_or("linear", |(n, ..)| n)
    }

    /// Code value -> scene-linear. Mirrored in WGSL by `wgsl_library`.
    pub fn decode(self, v: f64) -> f64 {
        match self {
            Transfer::Linear => v,
            Transfer::Srgb => {
                let v = v.clamp(0.0, 1.0);
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            }
            Transfer::Gamma24 => v.clamp(0.0, 1.0).powf(2.4),
            Transfer::ArriLogC3 => {
                // EI 800.
                let (cut, a, b, c, d, e, f) = (0.010591, 5.555556, 0.052272, 0.247190, 0.385537, 5.367655, 0.092809);
                if v > e * cut + f { (10f64.powf((v - d) / c) - b) / a } else { (v - f) / e }
            }
            Transfer::ArriLogC4 => {
                let a = (2f64.powi(18) - 16.0) / 117.45;
                let b = (1023.0 - 95.0) / 1023.0;
                let c = 95.0 / 1023.0;
                let s = (7.0 * std::f64::consts::LN_2 * 2f64.powf(7.0 - 14.0 * c / b)) / (a * b);
                let t = (2f64.powf(14.0 * (-c / b) + 6.0) - 64.0) / a;
                if v >= 0.0 { (2f64.powf(14.0 * (v - c) / b + 6.0) - 64.0) / a } else { v * s + t }
            }
            Transfer::SonySLog3 => {
                if v >= 171.2102946929 / 1023.0 {
                    10f64.powf((v * 1023.0 - 420.0) / 261.5) * 0.19 - 0.01
                } else {
                    (v * 1023.0 - 95.0) * 0.01125 / (171.2102946929 - 95.0)
                }
            }
            Transfer::PanasonicVLog => {
                if v < 0.181 { (v - 0.125) / 5.6 } else { 10f64.powf((v - 0.598206) / 0.241514) - 0.00873 }
            }
            Transfer::CanonLog3 => {
                let x = if v < 0.097465473 {
                    -(10f64.powf((0.12783901 - v) / 0.36726845) - 1.0) / 14.98325
                } else if v <= 0.15277891 {
                    (v - 0.12512219) / 1.9754798
                } else {
                    (10f64.powf((v - 0.12240537) / 0.36726845) - 1.0) / 14.98325
                };
                x * 0.9
            }
            Transfer::RedLog3G10 => {
                let (a, b, c, g) = (0.224282, 155.975327, 0.01, 15.1927);
                if v < 0.0 { v / g - c } else { (10f64.powf(v / a) - 1.0) / b - c }
            }
            Transfer::AppleLog => {
                let (r0, rt, c, b, gamma, beta) = (-0.05641088, 0.01, 47.28711236, 0.00964052, 0.08550479, 0.69336945);
                let pt = c * (rt - r0) * (rt - r0);
                if v >= pt {
                    2f64.powf((v - beta) / gamma) - b
                } else if v >= 0.0 {
                    (v / c).sqrt() + r0
                } else {
                    r0
                }
            }
            Transfer::DavinciIntermediate => {
                let (a, b, c, m, log_cut) = (0.0075, 7.0, 0.07329248, 10.44426855, 0.02740668);
                if v <= log_cut { v / m } else { 2f64.powf(v / c - b) - a }
            }
        }
    }

    /// Scene-linear -> code value, for the output encodings (sRGB, Rec.709
    /// video, linear). Camera logs are inputs only.
    pub fn encode(self, l: f64) -> Option<f64> {
        let l = l.clamp(0.0, 1.0);
        match self {
            Transfer::Linear => Some(l),
            Transfer::Srgb => Some(if l <= 0.0031308 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }),
            Transfer::Gamma24 => Some(l.powf(1.0 / 2.4)),
            _ => None,
        }
    }
}

/// An input color space: a transfer and a gamut. The presets below are
/// what cameras and file tags name; media nodes set the two halves with
/// their `input_transfer` and `input_gamut` params.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorSpace {
    pub transfer: Transfer,
    pub gamut: Gamut,
}

impl ColorSpace {
    pub const SRGB: ColorSpace = ColorSpace { transfer: Transfer::Srgb, gamut: Gamut::Rec709 };
    pub const REC709: ColorSpace = ColorSpace { transfer: Transfer::Gamma24, gamut: Gamut::Rec709 };
    pub const LINEAR_REC709: ColorSpace = ColorSpace { transfer: Transfer::Linear, gamut: Gamut::Rec709 };
    pub const ACESCG: ColorSpace = ColorSpace { transfer: Transfer::Linear, gamut: Gamut::Ap1 };

    /// Named presets (name, label, space): what tags and camera metadata
    /// identify.
    pub const NAMED: [(&'static str, &'static str, ColorSpace); 16] = [
        ("srgb", "sRGB", ColorSpace::SRGB),
        ("bt709", "Rec.709 (gamma 2.4)", ColorSpace::REC709),
        ("linear", "Linear Rec.709", ColorSpace::LINEAR_REC709),
        ("display_p3", "Display P3", ColorSpace { transfer: Transfer::Srgb, gamut: Gamut::P3D65 }),
        ("rec2020", "Rec.2020 (gamma 2.4)", ColorSpace { transfer: Transfer::Gamma24, gamut: Gamut::Rec2020 }),
        ("acescg", "ACEScg (linear AP1)", ColorSpace::ACESCG),
        ("aces2065", "ACES2065-1 (linear AP0)", ColorSpace { transfer: Transfer::Linear, gamut: Gamut::Ap0 }),
        ("arri_logc3", "ARRI LogC3 / Wide Gamut 3", ColorSpace { transfer: Transfer::ArriLogC3, gamut: Gamut::ArriWideGamut3 }),
        ("arri_logc4", "ARRI LogC4 / Wide Gamut 4", ColorSpace { transfer: Transfer::ArriLogC4, gamut: Gamut::ArriWideGamut4 }),
        ("sony_slog3", "Sony S-Log3 / S-Gamut3", ColorSpace { transfer: Transfer::SonySLog3, gamut: Gamut::SGamut3 }),
        ("sony_slog3_cine", "Sony S-Log3 / S-Gamut3.Cine", ColorSpace { transfer: Transfer::SonySLog3, gamut: Gamut::SGamut3Cine }),
        ("panasonic_vlog", "Panasonic V-Log / V-Gamut", ColorSpace { transfer: Transfer::PanasonicVLog, gamut: Gamut::VGamut }),
        ("canon_log3", "Canon Log 3 / Cinema Gamut", ColorSpace { transfer: Transfer::CanonLog3, gamut: Gamut::CinemaGamut }),
        ("red_log3g10", "RED Log3G10 / Wide Gamut RGB", ColorSpace { transfer: Transfer::RedLog3G10, gamut: Gamut::RedWideGamut }),
        ("apple_log", "Apple Log (Rec.2020)", ColorSpace { transfer: Transfer::AppleLog, gamut: Gamut::Rec2020 }),
        ("davinci_intermediate", "DaVinci Intermediate / Wide Gamut", ColorSpace { transfer: Transfer::DavinciIntermediate, gamut: Gamut::DavinciWideGamut }),
    ];

    pub fn named(name: &str) -> Option<ColorSpace> {
        ColorSpace::NAMED.iter().find(|(n, ..)| *n == name).map(|(_, _, c)| *c)
    }

    /// The space with either half replaced by an explicit `input_transfer`
    /// or `input_gamut` param value ("auto" or unknown keeps this one's).
    pub fn with_overrides(self, transfer: &str, gamut: &str) -> ColorSpace {
        ColorSpace {
            transfer: Transfer::named(transfer).unwrap_or(self.transfer),
            gamut: Gamut::named(gamut).unwrap_or(self.gamut),
        }
    }

    /// Code values -> ACEScg.
    pub fn to_working(self, rgb: [f64; 3]) -> [f64; 3] {
        apply(self.gamut.to_working(), rgb.map(|v| self.transfer.decode(v)))
    }

    /// A video stream's color tags (ffprobe names) and metadata tag values
    /// (lowercased), to a space. `assumed` is true when nothing identified
    /// it and Rec.709 was taken.
    pub fn detect_video(primaries: Option<&str>, transfer: Option<&str>, tags: &[String]) -> Detected {
        if let Some(space) = log_from_tags(tags) {
            return Detected { space, assumed: false };
        }
        let gamut = match primaries {
            Some("bt2020") => Some(Gamut::Rec2020),
            Some("smpte432") => Some(Gamut::P3D65),
            Some("bt709") => Some(Gamut::Rec709),
            _ => None,
        };
        let transfer_known = match transfer {
            Some("linear") => Some(Transfer::Linear),
            Some("iec61966-2-1") => Some(Transfer::Srgb),
            Some("bt709" | "bt2020-10" | "bt2020-12" | "smpte170m" | "bt470bg" | "gamma22") => Some(Transfer::Gamma24),
            _ => None,
        };
        let assumed = gamut.is_none() && transfer_known.is_none();
        let space = ColorSpace {
            transfer: transfer_known.unwrap_or(Transfer::Gamma24),
            gamut: gamut.unwrap_or(Gamut::Rec709),
        };
        Detected { space, assumed }
    }

    /// A still image from its ICC profile description (if any). Untagged
    /// stills are sRGB, by convention, so that is not an assumption; an
    /// unrecognized profile is.
    pub fn detect_still(icc_description: Option<&str>) -> Detected {
        let Some(desc) = icc_description.map(str::to_lowercase) else {
            return Detected { space: ColorSpace::SRGB, assumed: false };
        };
        let space = if desc.contains("p3") {
            Some(ColorSpace { transfer: Transfer::Srgb, gamut: Gamut::P3D65 })
        } else if desc.contains("2020") {
            Some(ColorSpace { transfer: Transfer::Gamma24, gamut: Gamut::Rec2020 })
        } else if desc.contains("srgb") || desc.contains("709") {
            Some(ColorSpace::SRGB)
        } else {
            None
        };
        Detected { space: space.unwrap_or(ColorSpace::SRGB), assumed: space.is_none() }
    }

    /// A linear (EXR) image from its `chromaticities` attribute. Without one
    /// the OpenEXR default is Rec.709, which is not an assumption.
    pub fn detect_linear(primaries: Option<[Xy; 3]>) -> Detected {
        match primaries {
            None => Detected { space: ColorSpace::LINEAR_REC709, assumed: false },
            Some(p) => match Gamut::matching(p, 0.002) {
                Some(gamut) => Detected { space: ColorSpace { transfer: Transfer::Linear, gamut }, assumed: false },
                None => Detected { space: ColorSpace::LINEAR_REC709, assumed: true },
            },
        }
    }
}

/// A detected input space, and whether it had to be guessed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detected {
    pub space: ColorSpace,
    pub assumed: bool,
}

/// Camera log formats named in container or stream metadata.
fn log_from_tags(tags: &[String]) -> Option<ColorSpace> {
    let has = |needle: &str| tags.iter().any(|t| t.contains(needle));
    let name = if has("logc4") {
        "arri_logc4"
    } else if has("logc") {
        "arri_logc3"
    } else if has("s-log3") || has("slog3") {
        if has("cine") { "sony_slog3_cine" } else { "sony_slog3" }
    } else if has("v-log") || has("vlog") {
        "panasonic_vlog"
    } else if has("canon log 3") || has("clog3") {
        "canon_log3"
    } else if has("log3g10") {
        "red_log3g10"
    } else if has("apple log") || has("applelog") {
        "apple_log"
    } else if has("davinci intermediate") {
        "davinci_intermediate"
    } else {
        return None;
    };
    ColorSpace::named(name)
}

/// Luminance weights of ACEScg (the Y row of AP1 -> XYZ).
pub fn working_luma() -> [f64; 3] {
    let ap1 = Gamut::Ap1.chromaticities();
    rgb_to_xyz([ap1[0], ap1[1], ap1[2]], ACES_WHITE)[1]
}

/// Converts a color authored in linear Rec.709 (schema 1 projects, and the
/// sRGB-based colors people type) to ACEScg, keeping alpha.
pub fn rec709_to_working(c: [f64; 4]) -> [f64; 4] {
    let rgb = apply(Gamut::Rec709.to_working(), [c[0], c[1], c[2]]);
    [rgb[0], rgb[1], rgb[2], c[3]]
}

/// An sRGB hex color ("#rrggbb" or "#rrggbbaa") as ACEScg RGBA.
pub fn hex_to_working(hex: &str) -> Option<[f64; 4]> {
    let h = hex.strip_prefix('#')?;
    if !matches!(h.len(), 6 | 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok().map(|v| v as f64 / 255.0);
    let a = if h.len() == 8 { byte(6)? } else { 1.0 };
    let lin = [byte(0)?, byte(2)?, byte(4)?].map(|v| Transfer::Srgb.decode(v));
    Some(rec709_to_working([lin[0], lin[1], lin[2], a]))
}

/// ACEScg RGBA as sRGB hex (clipped to the sRGB gamut), for display.
pub fn working_to_hex(c: [f64; 4]) -> String {
    let rgb = apply(Gamut::Rec709.from_working(), [c[0], c[1], c[2]]);
    let q = |v: f64| (Transfer::Srgb.encode(v).unwrap_or(0.0) * 255.0).round() as u8;
    let a = (c[3].clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 255 { format!("#{:02x}{:02x}{:02x}", q(rgb[0]), q(rgb[1]), q(rgb[2])) } else { format!("#{:02x}{:02x}{:02x}{a:02x}", q(rgb[0]), q(rgb[1]), q(rgb[2])) }
}

// ---- matrix helpers ----------------------------------------------------------

fn xy_to_xyz(c: Xy) -> [f64; 3] {
    [c[0] / c[1], 1.0, (1.0 - c[0] - c[1]) / c[1]]
}

/// RGB -> XYZ for primaries `p` and white `w` (white maps to Y = 1).
fn rgb_to_xyz(p: [Xy; 3], w: Xy) -> Mat3 {
    let cols = p.map(xy_to_xyz);
    let m = [[cols[0][0], cols[1][0], cols[2][0]], [cols[0][1], cols[1][1], cols[2][1]], [cols[0][2], cols[1][2], cols[2][2]]];
    let s = apply(inverse(m), xy_to_xyz(w));
    [[m[0][0] * s[0], m[0][1] * s[1], m[0][2] * s[2]], [m[1][0] * s[0], m[1][1] * s[1], m[1][2] * s[2]], [m[2][0] * s[0], m[2][1] * s[1], m[2][2] * s[2]]]
}

/// Bradford chromatic adaptation from white `from` to white `to`.
fn bradford(from: Xy, to: Xy) -> Mat3 {
    const B: Mat3 = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    let (s, d) = (apply(B, xy_to_xyz(from)), apply(B, xy_to_xyz(to)));
    let scale = [[d[0] / s[0], 0.0, 0.0], [0.0, d[1] / s[1], 0.0], [0.0, 0.0, d[2] / s[2]]];
    mul(inverse(B), mul(scale, B))
}

pub fn apply(m: Mat3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

pub fn mul(a: Mat3, b: Mat3) -> Mat3 {
    [0, 1, 2].map(|r| [0, 1, 2].map(|c| a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c]))
}

pub fn inverse(m: Mat3) -> Mat3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    [
        [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
        [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
        [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() < tol)
    }

    #[test]
    fn rec709_to_acescg_matches_the_published_matrix() {
        // ACES (Bradford) Rec.709 -> AP1.
        let published = [[0.6130974, 0.3395231, 0.0473795], [0.0701937, 0.9163539, 0.0134524], [0.0206156, 0.1095698, 0.8698147]];
        let m = Gamut::Rec709.to_working();
        for r in 0..3 {
            assert!(close(m[r], published[r], 2e-4), "row {r}: {:?} vs {:?}", m[r], published[r]);
        }
        assert!(close(apply(m, [1.0, 1.0, 1.0]), [1.0, 1.0, 1.0], 1e-9), "white stays white");
        assert!(close(apply(Gamut::Ap1.to_working(), [0.2, 0.5, 0.9]), [0.2, 0.5, 0.9], 1e-9), "ACEScg is the identity");
    }

    #[test]
    fn ap0_to_ap1_matches_the_published_matrix() {
        let published = [[1.4514393161, -0.2365107469, -0.2149285693], [-0.0765537734, 1.1762296998, -0.0996759264], [0.0083161484, -0.0060324498, 0.9977163014]];
        let m = Gamut::Ap0.to_working();
        for r in 0..3 {
            assert!(close(m[r], published[r], 2e-4), "row {r}: {:?}", m[r]);
        }
    }

    #[test]
    fn log_curves_put_middle_gray_where_the_vendors_say() {
        // Published 18% gray code values.
        for (t, code) in [
            (Transfer::ArriLogC3, 0.391007),
            (Transfer::ArriLogC4, 0.278396),
            (Transfer::SonySLog3, 420.0 / 1023.0),
            (Transfer::PanasonicVLog, 0.423311),
            (Transfer::CanonLog3, 0.343389),
            (Transfer::RedLog3G10, 1.0 / 3.0),
            (Transfer::AppleLog, 0.488271),
            (Transfer::DavinciIntermediate, 0.336043),
        ] {
            let lin = t.decode(code);
            assert!((lin - 0.18).abs() < 0.002, "{t:?}: {code} decodes to {lin}");
        }
    }

    #[test]
    fn output_encodings_invert_their_decodes() {
        for t in [Transfer::Linear, Transfer::Srgb, Transfer::Gamma24] {
            for v in [0.0, 0.002, 0.05, 0.18, 0.5, 1.0] {
                assert!((t.decode(t.encode(v).unwrap()) - v).abs() < 1e-9, "{t:?} {v}");
            }
        }
        assert!(Transfer::SonySLog3.encode(0.18).is_none(), "camera logs are inputs only");
    }

    #[test]
    fn hex_round_trips_and_luma_is_ap1() {
        let red = hex_to_working("#ff0000").unwrap();
        assert!(close([red[0], red[1], red[2]], [0.6130974, 0.0701937, 0.0206156], 2e-4));
        for hex in ["#ff0000", "#1d4ed8", "#ffffff", "#00000080"] {
            assert_eq!(working_to_hex(hex_to_working(hex).unwrap()), hex);
        }
        assert!(hex_to_working("red").is_none() && hex_to_working("#12345").is_none());
        let y = working_luma();
        assert!(close(y, [0.2722287, 0.6740818, 0.0536895], 1e-5), "{y:?}");
    }

    #[test]
    fn inputs_are_detected_from_their_tags() {
        let d = ColorSpace::detect_video(Some("bt2020"), Some("bt2020-10"), &[]);
        assert_eq!((d.space.gamut, d.space.transfer, d.assumed), (Gamut::Rec2020, Transfer::Gamma24, false));
        let d = ColorSpace::detect_video(None, None, &["arri logc4".into()]);
        assert_eq!((d.space, d.assumed), (ColorSpace::named("arri_logc4").unwrap(), false));
        let d = ColorSpace::detect_video(None, None, &["s-log3-cine".into()]);
        assert_eq!((d.space.transfer.name(), d.space.gamut.name()), ("sony_slog3", "sony_sgamut3_cine"));
        let d = ColorSpace::detect_video(None, None, &[]);
        assert_eq!((d.space, d.assumed), (ColorSpace::REC709, true), "untagged video is assumed Rec.709");
        assert_eq!(ColorSpace::detect_still(Some("Display P3")).space.gamut, Gamut::P3D65);
        assert!(!ColorSpace::detect_still(None).assumed && ColorSpace::detect_still(Some("Weird Profile")).assumed);
        let ap1 = [[0.713, 0.293], [0.165, 0.830], [0.128, 0.044]];
        assert_eq!(ColorSpace::detect_linear(Some(ap1)).space, ColorSpace::ACESCG);
        for (name, _, space) in ColorSpace::NAMED {
            assert_eq!(ColorSpace::named(name), Some(space));
        }
        for (name, _, t) in Transfer::NAMED {
            assert_eq!((Transfer::named(name), t.name()), (Some(t), name));
        }
        for (name, _, g) in Gamut::NAMED {
            assert_eq!((Gamut::named(name), g.name()), (Some(g), name));
        }
        assert_eq!(Transfer::NAMED.len(), Transfer::ALL.len());
        assert_eq!(Gamut::NAMED.len(), Gamut::ALL.len());
        // Either half can be set on its own.
        let s = ColorSpace::REC709.with_overrides("sony_slog3", "auto");
        assert_eq!((s.transfer, s.gamut), (Transfer::SonySLog3, Gamut::Rec709));
        let s = ColorSpace::REC709.with_overrides("auto", "rec2020");
        assert_eq!((s.transfer, s.gamut), (Transfer::Gamma24, Gamut::Rec2020));
    }
}
