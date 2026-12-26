//! Script-driven effects (shader files as `fx.*` nodes). Goldens live in
//! tests/golden/fx_*.png; `KOMPY_BLESS=1` rewrites them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use kompy_core::*;
use kompy_media::Pixels;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer, fx};

/// Tests that point the global effect registry at a project folder run one
/// at a time.
static REGISTRY: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Ctx {
    r: Renderer,
    rb: Readback,
    s: Session,
}

fn ctx(w: u32, h: u32) -> Ctx {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: w, height: h, ..Default::default() } }, Actor::User).unwrap();
    Ctx { r, rb, s }
}

impl Ctx {
    fn add(&mut self, id: &str, kind: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) {
        self.s
            .apply(
                Command::AddNode {
                    kind: kind.into(),
                    id: Some(id.into()),
                    name: None,
                    position: None,
                    params: params.iter().map(|(k, v)| (k.to_string(), Param::Static(v.clone()))).collect(),
                    inputs: inputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
                },
                Actor::User,
            )
            .unwrap_or_else(|e| panic!("adding {id} ({kind}): {e}"));
    }

    fn render(&mut self, node: &str, frame: i64, enc: Encoding) -> anyhow::Result<Pixels> {
        let out = self.r.render(&RenderRequest { project: self.s.project(), dir: None, node, frame, scale: 1.0 })?;
        self.rb.read(self.r.gpu(), &out.tex, enc)
    }

    fn px(&mut self, node: &str, frame: i64) -> Pixels {
        self.render(node, frame, Encoding::SrgbStraight).unwrap_or_else(|e| panic!("rendering {node}: {e:#}"))
    }

    /// Re-reads effect files and refreshes the session's catalog.
    fn reload(&mut self) {
        fx::registry().reload();
        self.r.sync_effects();
        self.s.set_catalog(self.r.catalog().clone());
    }
}

fn close(a: [f32; 4], b: [f32; 4], tol: f32) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
}

#[test]
fn built_ins_are_node_kinds() {
    let c = ctx(32, 32);
    let cat = c.r.catalog();
    for k in ["fx.plasma", "fx.chromatic_aberration", "fx.sparkles", "fx.ripple_wgsl"] {
        assert!(cat.get(k).is_some(), "{k} missing");
    }
    let ca = cat.get("fx.chromatic_aberration").unwrap();
    assert_eq!(ca.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["source", "mask"]);
    assert!(ca.param("amount").is_some() && ca.param("mix").is_some());
    assert!(cat.get("fx.plasma").unwrap().inputs.iter().all(|p| p.name == "mask"), "generators take no image input");
}

#[test]
fn shadertoy_snippet_pasted_verbatim_has_y_up_and_identity_round_trips() {
    let _guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("effects")).unwrap();
    // A typical ShaderToy snippet (only the header line added).
    std::fs::write(
        dir.path().join("effects/st_ramp.glsl"),
        "// @kompy name=\"Ramp\" inputs=0\n\
         void mainImage( out vec4 fragColor, in vec2 fragCoord )\n{\n\
         \x20   vec2 uv = fragCoord/iResolution.xy;\n\
         \x20   fragColor = vec4(uv.x, uv.y, 0.0, 1.0);\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("effects/st_identity.glsl"),
        "// @kompy name=\"Identity\" inputs=1\n\
         void mainImage(out vec4 fragColor, in vec2 fragCoord) { fragColor = texture(iChannel0, fragCoord / iResolution.xy); }\n",
    )
    .unwrap();
    fx::registry().set_project_dir(Some(dir.path()));
    let mut c = ctx(64, 32);
    c.reload();
    c.add("ramp", "fx.st_ramp", &[], &[]);
    let p = c.px("ramp", 0);
    // fragCoord.y grows upward (ShaderToy): green is high at the top.
    let (top, bottom) = (p.pixel(0, 0), p.pixel(0, 31));
    assert!(top[1] > 0.95 && bottom[1] < 0.05, "top {top:?} bottom {bottom:?}");
    assert!(p.pixel(63, 16)[0] > 0.95 && p.pixel(0, 16)[0] < 0.05);

    // Identity filter reproduces its input exactly (orientation + color).
    c.add("identity", "fx.st_identity", &[], &[("source", "ramp")]);
    let q = c.px("identity", 0);
    for (x, y) in [(3, 2), (40, 7), (60, 29)] {
        assert!(close(q.pixel(x, y), p.pixel(x, y), 2.0 / 255.0), "{x},{y}: {:?} vs {:?}", q.pixel(x, y), p.pixel(x, y));
    }
    fx::registry().set_project_dir(None);
}

#[test]
fn generators_animate_and_are_deterministic() {
    let mut c = ctx(48, 32);
    c.add("plasma", "fx.plasma", &[], &[]);
    let a = c.px("plasma", 5);
    let b = c.px("plasma", 20);
    let a2 = c.px("plasma", 5);
    assert_eq!(a.data, a2.data, "same frame, same picture");
    assert_ne!(a.data, b.data, "iTime moves it");
    // Static params with no time use stay cached across frames.
    c.add("solid", "solid", &[("color", Value::Vec4([0.2, 0.4, 0.6, 1.0]))], &[]);
    c.add("pix", "fx.pixelate", &[("cell", Value::Number(8.0))], &[("source", "solid")]);
    c.px("pix", 0);
    c.r.render(&RenderRequest { project: c.s.project(), dir: None, node: "pix", frame: 9, scale: 1.0 }).unwrap();
    assert_eq!(c.r.stats.nodes_rendered, 0, "pixelate does not use time, so frame 9 is a cache hit");
}

#[test]
fn mix_and_mask_apply_to_effects() {
    let mut c = ctx(32, 32);
    c.add("solid", "solid", &[("color", Value::Vec4([0.8, 0.1, 0.1, 1.0]))], &[]);
    c.add("crt", "fx.crt", &[("mix", Value::Number(0.0))], &[("source", "solid")]);
    let base = c.px("solid", 0);
    let mixed = c.px("crt", 0);
    assert!(close(base.pixel(16, 16), mixed.pixel(16, 16), 1.0 / 255.0), "mix 0 shows the input");
}

#[test]
fn expressions_drive_effect_params() {
    let mut c = ctx(32, 32);
    c.add("solid", "solid", &[("color", Value::Vec4([0.8, 0.1, 0.1, 1.0]))], &[]);
    c.add("crt", "fx.crt", &[], &[("source", "solid")]);
    // Off for the first half second (15 frames at 30 fps), then full.
    c.s.apply(Command::SetExpression { node: "crt".into(), param: "mix".into(), expr: "time < 0.5 ? 0 : 1".into() }, Actor::User).unwrap();
    let base = c.px("solid", 0).pixel(16, 16);
    assert!(close(c.px("crt", 0).pixel(16, 16), base, 1.0 / 255.0), "expression gives mix 0: input shows through");
    assert!(!close(c.px("crt", 20).pixel(16, 16), base, 1.0 / 255.0), "expression gives mix 1: effect applies");
}

#[test]
fn project_effect_edit_reload_and_removal() {
    let _guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let fxdir = dir.path().join("effects");
    std::fs::create_dir_all(&fxdir).unwrap();
    let file = fxdir.join("my_tint.glsl");
    let write = |color: &str| {
        std::fs::write(
            &file,
            format!(
                "// @kompy name=\"My Tint\" inputs=0\n// @param float level = 1 [0, 1]\n\
                 void mainImage(out vec4 o, in vec2 p) {{ o = vec4({color} * level, 1.0); }}\n"
            ),
        )
        .unwrap()
    };
    write("vec3(1.0, 0.0, 0.0)");
    fx::registry().set_project_dir(Some(dir.path()));
    let mut c = ctx(16, 16);
    c.reload();
    c.add("t", "fx.my_tint", &[], &[]);
    assert!(c.px("t", 0).pixel(8, 8)[0] > 0.99);

    // Edit: the same node picks up the new source.
    write("vec3(0.0, 1.0, 0.0)");
    c.reload();
    let p = c.px("t", 0).pixel(8, 8);
    assert!(p[1] > 0.99 && p[0] < 0.01, "{p:?}");

    // A compile error names the file and line.
    std::fs::write(&file, "// @kompy name=\"My Tint\" inputs=0\n// @param float level = 1 [0, 1]\nvoid mainImage(out vec4 o, in vec2 p) {\n  o = vec4(oops);\n}\n").unwrap();
    c.reload();
    let e = format!("{:#}", c.render("t", 0, Encoding::SrgbStraight).err().unwrap());
    assert!(e.contains("my_tint.glsl") && e.contains("line 4") && e.contains("oops"), "{e}");

    // Removed: the node errors clearly; nothing panics, and commands on it
    // say what is wrong.
    std::fs::remove_file(&file).unwrap();
    c.reload();
    let e = format!("{:#}", c.render("t", 0, Encoding::SrgbStraight).err().unwrap());
    assert!(e.contains("no longer available"), "{e}");
    let e = c.s.apply(Command::SetParam { node: "t".into(), param: "level".into(), value: Param::Static(Value::Number(0.5)) }, Actor::User).unwrap_err();
    assert!(e.0.contains("not available"), "{e}");
    fx::registry().set_project_dir(None);
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

#[test]
fn golden_effects() {
    let bless = std::env::var("KOMPY_BLESS").is_ok();
    let mut c = ctx(96, 64);
    c.add("ramp", "gradient", &[("mode", Value::String("linear".into())), ("start", Value::Vec2([0.0, 0.0])), ("end", Value::Vec2([96.0, 64.0]))], &[]);
    // (golden, kind, inputs); sparkles get a density that suits 96 px.
    let cases: &[(&str, &str, &[(&str, &str)])] = &[
        ("fx_plasma", "fx.plasma", &[]),
        ("fx_gradient_noise", "fx.gradient_noise", &[]),
        ("fx_sparkles", "fx.sparkles", &[]),
        ("fx_pixelate", "fx.pixelate", &[("source", "ramp")]),
        ("fx_kaleidoscope", "fx.kaleidoscope", &[("source", "ramp")]),
        ("fx_ripple_wgsl", "fx.ripple_wgsl", &[("source", "ramp")]),
    ];
    let mut failures = Vec::new();
    for (name, kind, inputs) in cases {
        let params: Vec<(&str, Value)> = if *kind == "fx.sparkles" { vec![("density", Value::Number(6.0))] } else { vec![] };
        c.add(name, kind, &params, inputs);
        let img = c.px(name, 12).to_rgba8();
        let path = golden_dir().join(format!("{name}.png"));
        if bless {
            img.save(&path).unwrap();
            continue;
        }
        let Ok(want) = image::open(&path).map(|i| i.to_rgba8()) else {
            failures.push(format!("{name}: missing golden (run with KOMPY_BLESS=1)"));
            continue;
        };
        let worst = img.pixels().zip(want.pixels()).flat_map(|(a, b)| (0..4).map(move |i| (a.0[i] as i32 - b.0[i] as i32).abs())).max().unwrap_or(0);
        if worst > 3 {
            failures.push(format!("{name}: differs by {worst}/255"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
