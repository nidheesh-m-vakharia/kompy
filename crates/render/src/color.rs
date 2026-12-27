//! WGSL color helpers, generated from `kompy_core::color` so the shaders and
//! the Rust side share one set of matrices. Prepended to every node shader
//! (through the kind header) and to the output and display passes.
//!
//! - `to_work(rgb, transfer, gamut)`: code values -> ACEScg (media decode)
//! - `srgb_to_work(rgb)`: sRGB code values -> ACEScg (SVG, characters, effects)
//! - `work_to_rec709(rgb)`: ACEScg -> linear Rec.709 (before display encodes)
//! - `luma(rgb)`: ACEScg luminance
//!
//! Transfer and gamut ids are the `repr(u8)` values of `color::Transfer` and
//! `color::Gamut`; the decode formulas mirror `Transfer::decode` (the render
//! tests compare the two).

use std::fmt::Write;
use std::sync::OnceLock;

use kompy_core::color::{Gamut, Mat3, Transfer, working_luma};

fn mat(m: Mat3) -> String {
    // WGSL matrices are built from columns.
    let col = |c: usize| format!("vec3<f32>({:.9}, {:.9}, {:.9})", m[0][c], m[1][c], m[2][c]);
    format!("mat3x3<f32>({}, {}, {})", col(0), col(1), col(2))
}

const DECODE: &str = r#"
fn decode1(v: f32, t: i32) -> f32 {
    switch t {
        case 1: { let x = clamp(v, 0.0, 1.0); return select(pow((x + 0.055) / 1.055, 2.4), x / 12.92, x <= 0.04045); }
        case 2: { return pow(clamp(v, 0.0, 1.0), 2.4); }
        case 3: { return select((v - 0.092809) / 5.367655, (pow(10.0, (v - 0.385537) / 0.247190) - 0.052272) / 5.555556, v > 5.367655 * 0.010591 + 0.092809); }
        case 4: {
            let a = (262144.0 - 16.0) / 117.45;
            let b = (1023.0 - 95.0) / 1023.0;
            let c = 95.0 / 1023.0;
            let s = (7.0 * log(2.0) * exp2(7.0 - 14.0 * c / b)) / (a * b);
            let t0 = (exp2(14.0 * (-c / b) + 6.0) - 64.0) / a;
            return select(v * s + t0, (exp2(14.0 * (v - c) / b + 6.0) - 64.0) / a, v >= 0.0);
        }
        case 5: { return select((v * 1023.0 - 95.0) * 0.01125 / (171.2102946929 - 95.0), pow(10.0, (v * 1023.0 - 420.0) / 261.5) * 0.19 - 0.01, v >= 171.2102946929 / 1023.0); }
        case 6: { return select(pow(10.0, (v - 0.598206) / 0.241514) - 0.00873, (v - 0.125) / 5.6, v < 0.181); }
        case 7: {
            var x = (pow(10.0, (v - 0.12240537) / 0.36726845) - 1.0) / 14.98325;
            if (v < 0.097465473) { x = -(pow(10.0, (0.12783901 - v) / 0.36726845) - 1.0) / 14.98325; }
            else if (v <= 0.15277891) { x = (v - 0.12512219) / 1.9754798; }
            return x * 0.9;
        }
        case 8: { return select((pow(10.0, v / 0.224282) - 1.0) / 155.975327 - 0.01, v / 15.1927 - 0.01, v < 0.0); }
        case 9: {
            let r0 = -0.05641088;
            let pt = 47.28711236 * (0.01 - r0) * (0.01 - r0);
            if (v >= pt) { return exp2((v - 0.69336945) / 0.08550479) - 0.00964052; }
            if (v >= 0.0) { return sqrt(v / 47.28711236) + r0; }
            return r0;
        }
        case 10: { return select(exp2(v / 0.07329248 - 7.0) - 0.0075, v / 10.44426855, v <= 0.02740668); }
        default: { return v; }
    }
}
fn decode3(c: vec3<f32>, t: i32) -> vec3<f32> { return vec3<f32>(decode1(c.r, t), decode1(c.g, t), decode1(c.b, t)); }
fn to_work(c: vec3<f32>, transfer: i32, gamut: i32) -> vec3<f32> { return TO_WORK[gamut] * decode3(c, transfer); }
fn srgb_to_work(c: vec3<f32>) -> vec3<f32> { return TO_WORK[0] * decode3(c, 1); }
fn work_to_rec709(c: vec3<f32>) -> vec3<f32> { return WORK_TO_REC709 * c; }
fn luma(c: vec3<f32>) -> f32 { return dot(c, WORK_LUMA); }
"#;

/// The Rec.709 -> ACEScg matrix as a constructor literal (`mat3` for GLSL,
/// `mat3x3<f32>` for WGSL; both take columns), for code that cannot include
/// the library (effect files).
pub fn rec709_to_work_literal(ty: &str) -> String {
    let m = Gamut::Rec709.to_working();
    let col = |c: usize| format!("{:.9}, {:.9}, {:.9}", m[0][c], m[1][c], m[2][c]);
    format!("{ty}({}, {}, {})", col(0), col(1), col(2))
}

/// The generated library (built once).
pub fn wgsl_library() -> &'static str {
    static LIB: OnceLock<String> = OnceLock::new();
    LIB.get_or_init(|| {
        let mut s = String::from("// Generated from kompy_core::color (working space: ACEScg).\n");
        let to: Vec<String> = Gamut::ALL.iter().map(|g| mat(g.to_working())).collect();
        writeln!(s, "const TO_WORK = array<mat3x3<f32>, {}>({});", to.len(), to.join(", ")).unwrap();
        writeln!(s, "const WORK_TO_REC709 = {};", mat(Gamut::Rec709.from_working())).unwrap();
        let y = working_luma();
        writeln!(s, "const WORK_LUMA = vec3<f32>({:.9}, {:.9}, {:.9});", y[0], y[1], y[2]).unwrap();
        debug_assert_eq!(Gamut::ALL.iter().position(|g| *g == Gamut::Rec709), Some(0));
        debug_assert_eq!(Transfer::Srgb as u8, 1);
        s.push_str(DECODE);
        s
    })
}

/// The color space a media node (video, image, image sequence) decodes
/// from, and where each half came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputColor {
    pub space: kompy_core::color::ColorSpace,
    /// Set explicitly with the node's `input_transfer` param (else from the file).
    pub explicit_transfer: bool,
    /// Set explicitly with the node's `input_gamut` param (else from the file).
    pub explicit_gamut: bool,
    /// Nothing in the file identified it, so a default (Rec.709) was taken
    /// for the half or halves left on auto.
    pub assumed: bool,
}

impl InputColor {
    /// How agents see it (get_node, check).
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "input_transfer": self.space.transfer.name(),
            "input_gamut": self.space.gamut.name(),
            "explicit": {"transfer": self.explicit_transfer, "gamut": self.explicit_gamut},
            "assumed": self.assumed,
        })
    }
}

/// What `node` decodes as: None for nodes that are not media inputs, or
/// that have no file yet. Probes the file (first frame for a sequence)
/// unless both halves are set explicitly.
pub fn input_color(dir: Option<&std::path::Path>, node: &kompy_core::Node) -> Option<anyhow::Result<InputColor>> {
    use kompy_core::color::{ColorSpace, Detected, Gamut, Transfer};
    if !matches!(node.kind.as_str(), "video" | "image" | "image_sequence") {
        return None;
    }
    let param = |name: &str| node.param_at(name, 0.0).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    let (transfer, gamut) = (param("input_transfer"), param("input_gamut"));
    let explicit_transfer = Transfer::named(&transfer).is_some();
    let explicit_gamut = Gamut::named(&gamut).is_some();
    let file = param("file");
    let detected = if explicit_transfer && explicit_gamut {
        Ok(Detected { space: ColorSpace::REC709, assumed: false })
    } else if file.is_empty() {
        return None;
    } else {
        (|| -> anyhow::Result<_> {
            Ok(match node.kind.as_str() {
                "video" => kompy_media::video::probe(&crate::resolve_media(dir, &file))?.color(),
                "image" => kompy_media::still::color_of(&crate::resolve_media(dir, &file))?,
                _ => {
                    let start = node.param_at("start_frame", 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
                    kompy_media::still::color_of(&crate::resolve_media(dir, &kompy_media::video::sequence_path(&file, start)?))?
                }
            })
        })()
    };
    Some(detected.map(|d| InputColor {
        space: d.space.with_overrides(&transfer, &gamut),
        explicit_transfer,
        explicit_gamut,
        assumed: d.assumed && !(explicit_transfer && explicit_gamut),
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn library_parses_as_wgsl() {
        let src = format!("{}\n@compute @workgroup_size(1) fn main() {{ _ = to_work(vec3<f32>(0.5), 3, 5); }}", super::wgsl_library());
        naga::front::wgsl::parse_str(&src).expect("valid WGSL");
    }

    #[test]
    fn ids_match_the_enums() {
        use kompy_core::color::{Gamut, Transfer};
        for (i, g) in Gamut::ALL.iter().enumerate() {
            assert_eq!(*g as usize, i);
        }
        for (i, t) in Transfer::ALL.iter().enumerate() {
            assert_eq!(*t as usize, i);
        }
    }
}
