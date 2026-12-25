use std::collections::BTreeMap;

use kompy_core::*;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};

fn add(s: &mut Session, kind: &str, id: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) -> Result<(), CommandError> {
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
    .map(|_| ())
}

#[test]
fn render3d_draws_a_lit_mesh_over_the_background() {
    let gpu = Gpu::headless().expect("GPU");
    let mut r = Renderer::new(gpu.clone()).unwrap();
    let rb = Readback::new(&gpu);
    let mut s = Session::new(r.catalog().clone());
    s.apply(Command::SetSettings { settings: Settings { width: 320, height: 180, ..Default::default() } }, Actor::User).unwrap();
    add(&mut s, "solid", "bg", &[("color", Value::Vec4([0.0, 0.0, 0.2, 1.0]))], &[]).unwrap();
    add(&mut s, "mesh3d", "ball", &[("shape", Value::String("sphere".into())), ("color", Value::Vec4([0.9, 0.3, 0.1, 1.0]))], &[]).unwrap();
    add(&mut s, "light3d", "key", &[], &[("scene", "ball")]).unwrap();
    add(&mut s, "render3d", "cam", &[("camera_x", Value::Number(0.0)), ("camera_y", Value::Number(0.0)), ("camera_z", Value::Number(4.0))], &[("scene", "key"), ("background", "bg")]).unwrap();

    let out = r.render(&RenderRequest { project: s.project(), dir: None, node: "cam", frame: 0, scale: 1.0 }).unwrap();
    let px = rb.read(&gpu, &out.tex, Encoding::LinearPremultiplied).unwrap();
    let centre = px.pixel(160, 90);
    let corner = px.pixel(2, 2);
    assert!((corner[2] - 0.2).abs() < 1e-3 && corner[3] > 0.999, "background shows outside the mesh: {corner:?}");
    assert!(centre[3] > 0.999, "the sphere covers the centre: {centre:?}");
    assert!(centre[0] > centre[2] && centre[0] > 0.05, "the sphere is lit and orange: {centre:?}");
    if let Ok(dir) = std::env::var("KOMPY_3D_PREVIEW") {
        rb.read(&gpu, &out.tex, Encoding::SrgbStraight).unwrap().save_png(&std::path::Path::new(&dir).join("scene3d.png")).unwrap();
    }

    // Scenes and images do not mix: a scene cannot feed an image input.
    let e = add(&mut s, "blur", "b", &[], &[("source", "ball")]).unwrap_err();
    assert!(e.0.contains("takes an image") && e.0.contains("outputs a 3D scene"), "{e}");
    // Viewing a scene node directly explains what to do.
    let e = r.render(&RenderRequest { project: s.project(), dir: None, node: "ball", frame: 0, scale: 1.0 }).err().unwrap();
    assert!(format!("{e:#}").contains("Render 3D"), "{e:#}");

    // Moving the mesh re-renders; the background stays cached.
    s.apply(Command::SetParam { node: "ball".into(), param: "position_x".into(), value: Param::Static(Value::Number(0.5)) }, Actor::User).unwrap();
    r.render(&RenderRequest { project: s.project(), dir: None, node: "cam", frame: 0, scale: 1.0 }).unwrap();
    assert_eq!(r.stats.nodes_rendered, 1, "only Render 3D re-renders");
}
