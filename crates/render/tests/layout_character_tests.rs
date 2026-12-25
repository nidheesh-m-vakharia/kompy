use std::collections::BTreeMap;

use kompy_core::*;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

fn add(s: &mut Session, kind: &str, id: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) {
    s.apply(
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
    .unwrap_or_else(|e| panic!("{id}: {e}"));
}

fn setup(w: u32, h: u32) -> (Renderer, Readback, Session) {
    let gpu = Gpu::headless().expect("GPU");
    let r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: w, height: h, ..Default::default() } }, Actor::User).unwrap();
    (r, rb, s)
}

fn render(r: &mut Renderer, rb: &Readback, p: &Project, node: &str, dir: Option<&std::path::Path>) -> kompy_media::Pixels {
    let out = r.render(&RenderRequest { project: p, dir, node, frame: 0, scale: 1.0 }).unwrap_or_else(|e| panic!("{e:#}"));
    rb.read(r.gpu(), &out.tex, Encoding::LinearPremultiplied).unwrap()
}

#[test]
fn one_project_two_layouts_with_overrides() {
    let (mut r, rb, mut s) = setup(160, 90);
    add(&mut s, "solid", "bg", &[("color", Value::Vec4([0.0, 0.0, 0.0, 1.0]))], &[]);
    add(
        &mut s,
        "shape",
        "box",
        &[
            ("shape", Value::String("rectangle".into())),
            ("dimensions", Value::Vec2([20.0, 20.0])),
            ("position", Value::Vec2([50.0, 0.0])),
        ],
        &[],
    );
    add(&mut s, "merge", "comp", &[], &[("background", "bg"), ("foreground", "box")]);
    s.apply(Command::AddLayout { name: "vertical".into(), width: 90, height: 160 }, Actor::User).unwrap();
    // Editing while "vertical" is active writes an override, not the base.
    s.apply(Command::SetActiveLayout { name: Some("vertical".into()) }, Actor::User).unwrap();
    s.apply(Command::SetParam { node: "box".into(), param: "position".into(), value: Param::Static(Value::Vec2([0.0, 50.0])) }, Actor::User)
        .unwrap();
    let n = &s.project().nodes["box"];
    assert_eq!(n.params["position"], Param::Static(Value::Vec2([50.0, 0.0])), "base unchanged");
    assert!(n.is_overridden(Some("vertical"), "position"));

    let land = s.project().for_layout(None).unwrap();
    let vert = s.project().for_layout(Some("vertical")).unwrap();
    let a = render(&mut r, &rb, &land, "comp", None);
    let b = render(&mut r, &rb, &vert, "comp", None);
    assert_eq!((a.width, a.height), (160, 90));
    assert_eq!((b.width, b.height), (90, 160));
    assert!(a.pixel(130, 45)[0] > 0.5, "landscape box to the right");
    assert!(a.pixel(80, 45)[0] < 0.1);
    assert!(b.pixel(45, 130)[0] > 0.5, "vertical box below centre");
    assert!(b.pixel(45, 80)[0] < 0.1);
    // The active layout drives a plain render of the live project.
    let live = render(&mut r, &rb, s.project(), "comp", None);
    assert_eq!((live.width, live.height), (90, 160));
    // Clearing the override falls back to the base value; errors are clear.
    s.apply(Command::ClearOverride { node: "box".into(), layout: "vertical".into(), param: "position".into() }, Actor::User).unwrap();
    assert!(s.project().nodes["box"].overrides.is_empty(), "no leaked empty override maps");
    let e = s.apply(Command::SetActiveLayout { name: Some("square".into()) }, Actor::User).unwrap_err();
    assert!(e.0.contains("base, vertical"), "{e}");
    // Undo restores the override.
    s.undo(Actor::User);
    assert!(s.project().nodes["box"].is_overridden(Some("vertical"), "position"));
}

#[test]
fn character_poses_rasterize_sharp_and_contacts_drive_follow() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/sample_character.svg"), dir.path().join("hero.svg")).unwrap();
    let (mut r, rb, mut s) = setup(400, 800);
    add(
        &mut s,
        "character",
        "hero",
        &[("file", Value::String("hero.svg".into())), ("pose", Value::String("wave".into())), ("zoom", Value::Number(2.0))],
        &[],
    );
    add(
        &mut s,
        "shape",
        "dot",
        &[("shape", Value::String("ellipse".into())), ("dimensions", Value::Vec2([10.0, 10.0]))],
        &[],
    );
    add(&mut s, "transform", "pin", &[("follow", Value::String("hero:hand_r".into()))], &[("source", "dot")]);
    let px = render(&mut r, &rb, s.project(), "hero", Some(dir.path()));
    // Sheet 200x400 at zoom 2 fills the 400x800 frame: the head (centre
    // 100,100 in the sheet) lands at 200,200.
    assert!(px.pixel(200, 200)[3] > 0.99, "head drawn at displayed size");
    assert!(px.pixel(5, 795)[3] < 0.01, "empty corner stays transparent");
    let p = render(&mut r, &rb, s.project(), "pin", Some(dir.path()));
    // hand_r in "wave" is at (151, 58) sheet px -> (302, 116) frame px.
    assert!(p.pixel(302, 116)[3] > 0.9, "the dot follows the raised hand");
    s.apply(Command::SetParam { node: "hero".into(), param: "pose".into(), value: Param::Static(Value::String("idle".into())) }, Actor::User)
        .unwrap();
    let p = render(&mut r, &rb, s.project(), "pin", Some(dir.path()));
    assert!(p.pixel(302, 524)[3] > 0.9, "and moves when the pose changes");
    if let Ok(out) = std::env::var("KOMPY_CHAR_PREVIEW") {
        let o = r.render(&RenderRequest { project: s.project(), dir: Some(dir.path()), node: "hero", frame: 0, scale: 1.0 }).unwrap();
        rb.read(r.gpu(), &o.tex, Encoding::SrgbStraight).unwrap().save_png(std::path::Path::new(&out)).unwrap();
    }
    s.apply(Command::SetParam { node: "hero".into(), param: "pose".into(), value: Param::Static(Value::String("dance".into())) }, Actor::User)
        .unwrap();
    let e = r.render(&RenderRequest { project: s.project(), dir: Some(dir.path()), node: "hero", frame: 0, scale: 1.0 }).err().unwrap();
    assert!(format!("{e:#}").contains("idle, wave"), "{e:#}");
}

#[test]
fn type_larger_than_the_frame_renders() {
    let (mut r, rb, mut s) = setup(320, 180);
    add(&mut s, "text", "huge", &[("text", Value::String("KOMPY".into())), ("font_size", Value::Number(6000.0))], &[]);
    let px = render(&mut r, &rb, s.project(), "huge", None);
    let covered = px.data.chunks_exact(4).filter(|p| p[3] > 0.5).count();
    assert!(covered > 0, "some of the giant glyphs land in the frame");
}
