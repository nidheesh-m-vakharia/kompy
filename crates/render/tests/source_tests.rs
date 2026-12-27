use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command as Proc;

use kompy_core::*;
use kompy_media::Pixels;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

struct T {
    r: Renderer,
    rb: Readback,
    s: Session,
}

fn setup(w: u32, h: u32) -> T {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: w, height: h, ..Default::default() } }, Actor::User).unwrap();
    T { r, rb, s }
}

impl T {
    fn add(&mut self, kind: &str, id: &str, params: Vec<(&str, Value)>, inputs: &[(&str, &str)]) {
        self.s
            .apply(
                Command::AddNode {
                    kind: kind.into(),
                    id: Some(id.into()),
                    name: None,
                    position: None,
                    params: params.into_iter().map(|(k, v)| (k.to_string(), Param::Static(v))).collect(),
                    inputs: inputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
                },
                Actor::User,
            )
            .unwrap();
    }

    fn render_at(&mut self, node: &str, frame: i64, dir: Option<&Path>, enc: Encoding) -> Pixels {
        let out = self.r.render(&RenderRequest { project: self.s.project(), dir, node, frame, scale: 1.0 }).unwrap();
        self.rb.read(self.r.gpu(), &out.tex, enc).unwrap()
    }

    fn render(&mut self, node: &str) -> Pixels {
        self.render_at(node, 0, None, Encoding::LinearPremultiplied)
    }
}

fn a(px: &Pixels, x: u32, y: u32) -> f32 {
    px.pixel(x, y)[3]
}

fn pt(x: f64, y: f64) -> Value {
    Value::Vec2([x, y])
}

#[test]
fn rect_mask_feather_is_symmetric_about_the_edge() {
    let mut t = setup(128, 64);
    // 64 px wide rect centered: edges at x = 32 and x = 96 (pixel space).
    t.add("rect_mask", "m", vec![("dimensions", pt(64.0, 40.0)), ("feather", Value::Number(16.0))], &[]);
    let px = t.render("m");
    assert!(a(&px, 64, 32) > 0.99, "center {}", a(&px, 64, 32));
    assert!(a(&px, 2, 32) < 0.01, "outside {}", a(&px, 2, 32));
    // Pixel 95 has its center at 95.5: 0.5 px inside the edge.
    let edge = a(&px, 95, 32);
    assert!((edge - 0.53).abs() < 0.03, "edge {edge}");
    // Symmetric: centers 4.5 px inside (91.5) and outside (100.5) sum to 1.
    let (inside, outside) = (a(&px, 91, 32), a(&px, 100, 32));
    assert!((inside + outside - 1.0).abs() < 0.02, "{inside} + {outside}");
    // RGB is premultiplied white.
    let p = px.pixel(91, 32);
    assert!((p[0] - p[3]).abs() < 1e-3);
}

#[test]
fn mask_invert_expansion_and_combine() {
    let mut t = setup(128, 64);
    t.add("rect_mask", "inv", vec![("dimensions", pt(64.0, 40.0)), ("invert", Value::Bool(true))], &[]);
    let px = t.render("inv");
    assert!(a(&px, 64, 32) < 0.01 && a(&px, 2, 2) > 0.99);

    // Expansion of 8 moves the 50% point from x=96 to x=104.
    t.add("rect_mask", "grow", vec![("dimensions", pt(64.0, 40.0)), ("expansion", Value::Number(8.0))], &[]);
    let px = t.render("grow");
    assert!(a(&px, 102, 32) > 0.99 && a(&px, 106, 32) < 0.01);

    // Left rect (x in [16, 64)) and right rect (x in [48, 112)).
    t.add("rect_mask", "left", vec![("position", pt(-24.0, 0.0)), ("dimensions", pt(48.0, 64.0))], &[]);
    for (mode, inside_only_left, overlap, only_right) in
        [("add", 1.0, 1.0, 1.0), ("subtract", 1.0, 0.0, 0.0), ("intersect", 0.0, 1.0, 0.0), ("difference", 1.0, 0.0, 1.0)]
    {
        let id = format!("right_{mode}");
        t.add(
            "rect_mask",
            &id,
            vec![("position", pt(16.0, 0.0)), ("dimensions", pt(64.0, 64.0)), ("mode", Value::String(mode.into()))],
            &[("mask", "left")],
        );
        let px = t.render(&id);
        assert!((a(&px, 30, 32) - inside_only_left).abs() < 0.01, "{mode} left");
        assert!((a(&px, 56, 32) - overlap).abs() < 0.01, "{mode} overlap");
        assert!((a(&px, 100, 32) - only_right).abs() < 0.01, "{mode} right");
    }
}

#[test]
fn ellipse_and_bezier_masks_match_their_geometry() {
    let mut t = setup(128, 128);
    t.add("ellipse_mask", "e", vec![("dimensions", pt(80.0, 40.0))], &[]);
    let px = t.render("e");
    assert!(a(&px, 64, 64) > 0.99);
    assert!(a(&px, 64, 90) < 0.01, "above/below the 20 px semi-axis");
    assert!(a(&px, 100, 64) > 0.99 && a(&px, 108, 64) < 0.01, "40 px semi-axis");

    // A square bezier path equals a square rect mask.
    let p = |id: &str, x: f64, y: f64| PathPoint { id: id.into(), pos: [x, y], in_handle: [0.0; 2], out_handle: [0.0; 2] };
    let square = BezierPath { closed: true, points: vec![p("a", -30.0, -20.0), p("b", 30.0, -20.0), p("c", 30.0, 20.0), p("d", -30.0, 20.0)] };
    t.add("bezier_mask", "b", vec![("path", Value::Path(square)), ("feather", Value::Number(6.0))], &[]);
    t.add("rect_mask", "r", vec![("dimensions", pt(60.0, 40.0)), ("feather", Value::Number(6.0))], &[]);
    let (pb, pr) = (t.render("b"), t.render("r"));
    let mut max = 0.0f32;
    for y in 0..128 {
        for x in 0..128 {
            max = max.max((a(&pb, x, y) - a(&pr, x, y)).abs());
        }
    }
    assert!(max < 0.02, "bezier vs rect max diff {max}");

    // Curved handles bulge the edge outward.
    let round = BezierPath {
        closed: true,
        points: vec![
            PathPoint { id: "t".into(), pos: [0.0, -40.0], in_handle: [-22.0, 0.0], out_handle: [22.0, 0.0] },
            PathPoint { id: "r".into(), pos: [40.0, 0.0], in_handle: [0.0, -22.0], out_handle: [0.0, 22.0] },
            PathPoint { id: "b".into(), pos: [0.0, 40.0], in_handle: [22.0, 0.0], out_handle: [-22.0, 0.0] },
            PathPoint { id: "l".into(), pos: [-40.0, 0.0], in_handle: [0.0, 22.0], out_handle: [0.0, -22.0] },
        ],
    };
    t.add("bezier_mask", "circle", vec![("path", Value::Path(round))], &[]);
    let pc = t.render("circle");
    // Diagonal at radius 36 (inside a circle of 40, outside the diamond).
    let d = (36.0f32 / 2f32.sqrt()) as u32;
    assert!(a(&pc, 64 + d, 64 + d) > 0.9, "{}", a(&pc, 64 + d, 64 + d));
}

#[test]
fn shapes_fill_and_stroke() {
    let mut t = setup(128, 128);
    t.add(
        "shape",
        "s",
        vec![("dimensions", pt(60.0, 60.0)), ("fill_color", Value::Vec4([1.0, 0.0, 0.0, 0.5]))],
        &[],
    );
    let px = t.render("s");
    let c = px.pixel(64, 64);
    assert!((c[0] - 0.5).abs() < 0.01 && (c[3] - 0.5).abs() < 0.01, "premultiplied fill {c:?}");
    assert!(a(&px, 100, 64) < 0.01);

    t.add(
        "shape",
        "ring",
        vec![
            ("shape", Value::String("ellipse".into())),
            ("dimensions", pt(80.0, 80.0)),
            ("fill", Value::Bool(false)),
            ("stroke", Value::Bool(true)),
            ("stroke_width", Value::Number(8.0)),
            ("stroke_color", Value::Vec4([0.0, 1.0, 0.0, 1.0])),
        ],
        &[],
    );
    let px = t.render("ring");
    assert!(a(&px, 64, 64) < 0.01, "hollow");
    assert!(a(&px, 103, 64) > 0.95, "on the stroke {}", a(&px, 103, 64));

    for shape in ["polygon", "star"] {
        let id = format!("p_{shape}");
        t.add("shape", &id, vec![("shape", Value::String(shape.into())), ("dimensions", pt(100.0, 100.0))], &[]);
        let px = t.render(&id);
        assert!(a(&px, 64, 64) > 0.99, "{shape} center");
        assert!(a(&px, 64, 16) > 0.5, "{shape} top vertex at y = -50");
        assert!(a(&px, 4, 4) < 0.01, "{shape} corner");
    }
}

#[test]
fn text_renders_centered_glyphs() {
    let mut t = setup(320, 120);
    t.add(
        "text",
        "t",
        vec![("text", Value::String("Kompy".into())), ("font_size", Value::Number(60.0)), ("position", pt(0.0, 20.0))],
        &[],
    );
    let px = t.render("t");
    let (mut x0, mut x1, mut total) = (u32::MAX, 0, 0.0);
    for y in 0..120 {
        for x in 0..320 {
            let v = a(&px, x, y);
            total += v;
            if v > 0.5 {
                x0 = x0.min(x);
                x1 = x1.max(x);
            }
        }
    }
    assert!(total > 200.0, "glyph coverage {total}");
    let mid = (x0 + x1) as f32 / 2.0;
    assert!((mid - 160.0).abs() < 6.0, "centered at {mid} ({x0}..{x1})");
    // Glyphs sit above the baseline at y = 60 + 20.
    assert!(a(&px, 160, 110) < 0.01);
}

/// Writes a composite of the generators for eyeballing:
/// $TMPDIR/kompy_sources_preview.png
#[test]
fn preview_composite() {
    let mut t = setup(480, 270);
    t.add("solid", "bg", vec![("color", Value::Vec4([0.02, 0.02, 0.03, 1.0]))], &[]);
    t.add(
        "shape",
        "star",
        vec![
            ("shape", Value::String("star".into())),
            ("dimensions", pt(160.0, 160.0)),
            ("position", pt(-140.0, 10.0)),
            ("fill_color", Value::Vec4([0.9, 0.5, 0.1, 1.0])),
            ("stroke", Value::Bool(true)),
            ("stroke_color", Value::Vec4([1.0, 1.0, 1.0, 1.0])),
        ],
        &[],
    );
    t.add("merge", "m1", vec![], &[("background", "bg"), ("foreground", "star")]);
    t.add(
        "ellipse_mask",
        "glow",
        vec![("dimensions", pt(140.0, 90.0)), ("position", pt(130.0, 0.0)), ("feather", Value::Number(50.0))],
        &[],
    );
    t.add("merge", "m2", vec![("mode", Value::String("screen".into()))], &[("background", "m1"), ("foreground", "glow")]);
    t.add(
        "text",
        "title",
        vec![("text", Value::String("Kompy text".into())), ("font_size", Value::Number(44.0)), ("position", pt(0.0, 110.0))],
        &[],
    );
    t.add("merge", "out", vec![], &[("background", "m2"), ("foreground", "title")]);
    let px = t.render_at("out", 0, None, Encoding::SrgbStraight);
    px.save_png(&std::env::temp_dir().join("kompy_sources_preview.png")).unwrap();
}

#[test]
fn svg_rasterizes_at_output_size() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("logo.svg"),
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><rect width="40" height="20" fill="#ff0000"/></svg>"##,
    )
    .unwrap();
    let mut t = setup(100, 100);
    t.add("svg", "v", vec![("file", Value::String("logo.svg".into())), ("fit", Value::String("none".into()))], &[]);
    // sRGB in, sRGB out: the red survives the trip through ACEScg.
    let px = t.render_at("v", 0, Some(dir.path()), Encoding::SrgbStraight);
    let c = px.pixel(50, 50);
    assert!(c[0] > 0.98 && c[1] < 0.01 && c[3] > 0.99, "{c:?}");
    assert!(a(&px, 50, 35) < 0.01, "20 px tall, centered");
    assert!(a(&px, 25, 50) < 0.01 && a(&px, 34, 50) > 0.99, "40 px wide");
    // Fit scales the vector to the frame width.
    t.add("svg", "f", vec![("file", Value::String("logo.svg".into()))], &[]);
    let px = t.render_at("f", 0, Some(dir.path()), Encoding::LinearPremultiplied);
    assert!(a(&px, 1, 50) > 0.99 && a(&px, 50, 20) < 0.01);
}

fn make_red_blue_clip(dir: &Path) {
    // 1 s red then 1 s blue at 10 fps, stored losslessly.
    let ok = Proc::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-filter_complex"])
        .arg("color=c=red:s=32x32:r=10:d=1[a];color=c=blue:s=32x32:r=10:d=1[b];[a][b]concat=n=2:v=1")
        .args(["-c:v", "png"])
        .arg(dir.join("rb.mov"))
        .status()
        .expect("ffmpeg must be installed");
    assert!(ok.success());
}

#[test]
fn video_maps_project_frames_to_source_frames() {
    let dir = tempfile::tempdir().unwrap();
    make_red_blue_clip(dir.path());
    let mut t = setup(32, 32);
    let mut settings = t.s.project().settings.clone();
    settings.frame_rate = Rational::new(10, 1);
    t.s.apply(Command::SetSettings { settings }, Actor::User).unwrap();
    t.add("video", "v", vec![("file", Value::String("rb.mov".into())), ("input_transfer", Value::String("srgb".into()))], &[]);
    let at = |t: &mut T, f| t.render_at("v", f, Some(dir.path()), Encoding::SrgbStraight).pixel(16, 16);
    let red = |c: [f32; 4]| c[0] > 0.9 && c[2] < 0.05;
    let blue = |c: [f32; 4]| c[2] > 0.9 && c[0] < 0.05;
    // Project at 10 fps: 1:1.
    assert!(red(at(&mut t, 5)));
    assert!(blue(at(&mut t, 15)));
    assert!(red(at(&mut t, 3)), "seek back");
    // Project at 20 fps: source frame = floor(f / 2).
    let mut settings = t.s.project().settings.clone();
    settings.frame_rate = Rational::new(20, 1);
    t.s.apply(Command::SetSettings { settings }, Actor::User).unwrap();
    assert!(red(at(&mut t, 19)));
    assert!(blue(at(&mut t, 21)));
    // Layer offset 10: source frame 0 lands on project frame 10.
    t.s.apply(Command::SetTimeRange { node: "v".into(), time: Some(TimeRange { start: 0, end: 200, offset: 10 }) }, Actor::User)
        .unwrap();
    assert!(red(at(&mut t, 29)));
    assert!(blue(at(&mut t, 31)));
}

#[test]
fn image_sequence_steps_through_files() {
    let dir = tempfile::tempdir().unwrap();
    for (i, rgb) in [[255u8, 0, 0], [0, 255, 0], [0, 0, 255]].iter().enumerate() {
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
        img.save(dir.path().join(format!("shot.{:04}.png", i + 1))).unwrap();
    }
    let mut t = setup(8, 8);
    t.add("image_sequence", "q", vec![("file", Value::String("shot.####.png".into()))], &[]);
    let at = |t: &mut T, f| t.render_at("q", f, Some(dir.path()), Encoding::SrgbStraight).pixel(4, 4);
    assert!(at(&mut t, 0)[0] > 0.99);
    assert!(at(&mut t, 1)[1] > 0.99);
    assert!(at(&mut t, 2)[2] > 0.99);
    // Past the last file the sequence has ended: nothing, not an error.
    assert_eq!(at(&mut t, 5)[3], 0.0, "transparent after the last frame");
    // A gap inside the sequence is still an error, naming the missing file.
    std::fs::remove_file(dir.path().join("shot.0002.png")).unwrap();
    let e = t.r.render(&RenderRequest { project: t.s.project(), dir: Some(dir.path()), node: "q", frame: 1, scale: 1.0 }).err().unwrap();
    assert!(format!("{e:#}").contains("shot.0002.png"), "{e:#}");
    assert_eq!(kompy_media::video::sequence_range(&dir.path().join("shot.####.png")), Some((1, 3)));
    assert_eq!(kompy_media::video::sequence_range(&dir.path().join("shot.%04d.png")), Some((1, 3)));
}

/// Every named color space decodes on the GPU exactly as the Rust math says
/// (the WGSL library mirrors `kompy_core::color`), straight into ACEScg.
#[test]
fn media_decodes_every_color_space_into_acescg() {
    use kompy_core::color::ColorSpace;
    let dir = tempfile::tempdir().unwrap();
    // Code values covering toes, mid tones and highlights of the log curves.
    let codes: [[f64; 3]; 4] = [[0.08, 0.2, 0.33], [0.4, 0.5, 0.6], [0.7, 0.62, 0.15], [0.95, 0.85, 0.9]];
    let q = |v: f64| (v * 65535.0).round() as u16;
    let mut img = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(4, 1);
    for (i, c) in codes.iter().enumerate() {
        img.put_pixel(i as u32, 0, image::Rgba([q(c[0]), q(c[1]), q(c[2]), 65535]));
    }
    img.save(dir.path().join("codes.png")).unwrap();
    let mut t = setup(4, 1);
    // Every camera/tag preset, set as its two halves.
    for (name, _, space) in ColorSpace::NAMED {
        let id = format!("i_{name}");
        let params = vec![
            ("file", Value::String("codes.png".into())),
            ("fit", Value::String("none".into())),
            ("input_transfer", Value::String(space.transfer.name().into())),
            ("input_gamut", Value::String(space.gamut.name().into())),
        ];
        t.add("image", &id, params, &[]);
        let px = t.render_at(&id, 0, Some(dir.path()), Encoding::LinearStraight);
        for (i, c) in codes.iter().enumerate() {
            let code = c.map(|v| q(v) as f64 / 65535.0);
            let want = space.to_working(code);
            let got = px.pixel(i as u32, 0);
            for ch in 0..3 {
                // Relative for super-whites: the f16 working buffer has a 0.06 step near 100.
                let tol = 4e-3 * want[ch].abs().max(1.0);
                assert!((got[ch] as f64 - want[ch]).abs() < tol, "{name} code {code:?} channel {ch}: GPU {} vs Rust {}", got[ch], want[ch]);
            }
        }
    }
}

/// Untagged stills are sRGB; in working space an sRGB red is ACEScg's
/// image of Rec.709 red, and the sRGB output gives the file's red back.
#[test]
fn stills_decode_to_acescg_and_encode_back_to_srgb() {
    let dir = tempfile::tempdir().unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255])).save(dir.path().join("red.png")).unwrap();
    let mut t = setup(2, 2);
    t.add("image", "i", vec![("file", Value::String("red.png".into())), ("fit", Value::String("none".into()))], &[]);
    let lin = t.render_at("i", 0, Some(dir.path()), Encoding::LinearStraight).pixel(0, 0);
    let want = kompy_core::color::rec709_to_working([1.0, 0.0, 0.0, 1.0]);
    for ch in 0..3 {
        assert!((lin[ch] as f64 - want[ch]).abs() < 2e-3, "working {lin:?} vs {want:?}");
    }
    let out = t.render_at("i", 0, Some(dir.path()), Encoding::SrgbStraight).pixel(0, 0);
    assert!(out[0] > 0.995 && out[1] < 0.005 && out[2] < 0.005, "{out:?}");
    // Video output: Rec.709 primaries with the BT.1886 gamma 2.4.
    let grey = kompy_core::color::rec709_to_working([0.18, 0.18, 0.18, 1.0]);
    t.add("solid", "g", vec![("color", Value::Vec4(grey))], &[]);
    let v = t.render_at("g", 0, None, Encoding::Bt709Straight).pixel(0, 0);
    assert!((v[0] as f64 - 0.18f64.powf(1.0 / 2.4)).abs() < 2e-3, "{v:?}");
}

mod text_faces {
    use kompy_render::sources::{Face, TextSystem, rasterize_svg_text};

    const VIEW: [f32; 4] = [-1e7, -1e7, 2e7, 2e7];

    fn ink(px: &kompy_media::Pixels) -> (f32, [u32; 4]) {
        let (mut sum, mut b) = (0.0, [u32::MAX, u32::MAX, 0, 0]);
        for y in 0..px.height {
            for x in 0..px.width {
                let a = px.pixel(x, y)[3];
                if a > 0.0 {
                    sum += a;
                    b = [b[0].min(x), b[1].min(y), b[2].max(x + 1), b[3].max(y + 1)];
                }
            }
        }
        (sum, b)
    }

    #[test]
    fn bold_is_heavier_than_regular() {
        let mut ts = TextSystem::new();
        let regular = ts.rasterize("Weight", Face::regular("Helvetica"), 80.0, 0, 0.0, 1.2, VIEW);
        let bold = ts.rasterize("Weight", Face { weight: 700, ..Face::regular("Helvetica") }, 80.0, 0, 0.0, 1.2, VIEW);
        let (r, b) = (ink(&regular.pixels).0, ink(&bold.pixels).0);
        assert!(b > r * 1.15, "bold ink {b} vs regular {r}");
    }

    #[test]
    fn measure_matches_the_rendered_glyphs() {
        let mut ts = TextSystem::new();
        for (text, align) in [("Snacking, reimagined.", 1), ("Two\nlines here", 0), ("Right", 2)] {
            let face = Face { weight: 600, ..Face::regular("Helvetica") };
            let m = ts.measure(text, face, 64.0, align, 2.0, 1.2);
            let r = ts.rasterize(text, face, 64.0, align, 2.0, 1.2, VIEW);
            let (_, b) = ink(&r.pixels);
            let rendered = [b[0] as f32 - r.anchor[0], b[1] as f32 - r.anchor[1], b[2] as f32 - r.anchor[0], b[3] as f32 - r.anchor[1]];
            for i in 0..4 {
                assert!((m.ink[i] - rendered[i]).abs() <= 1.0, "{text:?} ink {:?} vs rendered {:?}", m.ink, rendered);
            }
            assert_eq!(m.lines, text.lines().count());
            assert!(m.width >= m.ink[2] - m.ink[0] - 1.0);
        }
    }

    #[test]
    fn fonts_are_listed_and_checked() {
        let mut ts = TextSystem::new();
        let helv = ts.families("helvetica");
        assert!(helv.iter().any(|f| f.family == "Helvetica" && f.faces.iter().any(|x| x.weight >= 700)), "{helv:?}");
        assert!(ts.has_family("helvetica") && ts.has_family("") && !ts.has_family("Definitely Not A Font"));
    }

    #[test]
    fn svg_text_and_text_paths_draw() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100" width="200" height="100">
            <defs><path id="arc" d="M20 80 A80 80 0 0 1 180 80"/></defs>
            <text x="100" y="40" text-anchor="middle" font-family="Helvetica" font-weight="bold" font-size="28">BANANA</text>
            <text font-family="Helvetica" font-size="14"><textPath href="#arc">THE ORIGINAL SNACK</textPath></text>
        </svg>"##;
        let (px, _) = rasterize_svg_text(svg, None, 2.0).unwrap();
        let (sum, b) = ink(&px);
        assert!(sum > 500.0, "text drew ({sum} coverage)");
        assert!(b[1] < 60 && b[3] > 140, "both the title and the arc text drew: {b:?}");
    }
}

#[test]
fn text_node_weight_and_style_params_render() {
    let mut t = setup(400, 120);
    let base = |extra: Vec<(&'static str, Value)>| {
        let mut p = vec![("text", Value::String("Banana".into())), ("font", Value::String("Helvetica".into())), ("font_size", Value::Number(72.0))];
        p.extend(extra);
        p
    };
    t.add("text", "regular", base(vec![]), &[]);
    t.add("text", "bold", base(vec![("weight", Value::String("bold".into()))]), &[]);
    t.add("text", "italic", base(vec![("style", Value::String("italic".into()))]), &[]);
    let cov = |px: &Pixels| px.data.chunks_exact(4).map(|c| c[3]).sum::<f32>();
    let (r, b) = (t.render("regular"), t.render("bold"));
    assert!(cov(&b) > cov(&r) * 1.15, "bold {} vs regular {}", cov(&b), cov(&r));
    assert_ne!(t.render("italic").data, r.data, "italic draws a different face");
}
