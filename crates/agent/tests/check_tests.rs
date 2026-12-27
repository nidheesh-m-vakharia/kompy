use std::collections::BTreeMap;
use std::sync::Arc;

use kompy_agent::check::{CheckOptions, CheckReport, Severity, run};
use kompy_agent::frames::{SheetArg, TimeSpec, contact_sheet};
use kompy_agent::{RenderFn, gpu_render_fn};
use kompy_core::*;
use kompy_render::{Gpu, Renderer};

fn setup(duration: u32) -> Option<(RenderFn, Session)> {
    let gpu = match Gpu::headless() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("skipping: {e}");
            return None;
        }
    };
    let catalog = Renderer::new(gpu.clone()).unwrap().catalog().clone();
    let mut s = Session::new(catalog);
    s.apply(Command::SetSettings { settings: Settings { width: 320, height: 180, duration, ..Default::default() } }, Actor::User).unwrap();
    Some((gpu_render_fn(gpu).unwrap(), s))
}

fn add(s: &mut Session, kind: &str, id: &str, params: &[(&str, Value)], inputs: &[(&str, &str)]) {
    s.apply(
        Command::AddNode {
            kind: kind.into(),
            id: Some(id.into()),
            name: Some(id.into()),
            position: None,
            params: params.iter().map(|(k, v)| (k.to_string(), Param::Static(v.clone()))).collect(),
            inputs: inputs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
        },
        Actor::User,
    )
    .unwrap();
}

fn key(s: &mut Session, node: &str, param: &str, frame: i64, v: Value, interp: Interp) {
    s.apply(Command::SetKeyframe { node: node.into(), param: param.into(), frame, value: v, interp: Some(interp), ease: None }, Actor::User)
        .unwrap();
}

fn check(render: &RenderFn, s: &Session, node: &str) -> CheckReport {
    run(render, Arc::new(s.project().clone()), None, node, CheckOptions { analysis_width: 96, ..Default::default() }).unwrap()
}

fn kinds(r: &CheckReport) -> Vec<&str> {
    r.issues.iter().map(|i| i.kind.as_str()).collect()
}

const WHITE: Value = Value::Vec4([1.0, 1.0, 1.0, 1.0]);
const BLACK: Value = Value::Vec4([0.0, 0.0, 0.0, 1.0]);

#[test]
fn flashing_blank_and_abrupt_changes() {
    let Some((render, mut s)) = setup(60) else { return };
    // Black/white every 2 frames for the first second: 7 flashes a second.
    add(&mut s, "solid", "strobe", &[], &[]);
    for f in (0..30).step_by(2) {
        key(&mut s, "strobe", "color", f, if f % 4 == 0 { WHITE } else { BLACK }, Interp::Hold);
    }
    key(&mut s, "strobe", "color", 30, BLACK, Interp::Hold);
    let r = check(&render, &s, "strobe");
    let flash = r.issues.iter().find(|i| i.kind == "flashing").expect("flashing reported");
    assert_eq!(flash.severity, Severity::Error);
    assert!(flash.frame < 5, "{flash:?}");
    // The second half is one flat color: blank, and the first change into
    // it is not at a marker.
    assert!(r.issues.iter().any(|i| i.kind == "blank" && i.end_frame == Some(59)), "{:?}", kinds(&r));
    assert!(kinds(&r).contains(&"jumpy_cut"));
    // Every issue carries a time, an element and a fix.
    assert!(r.issues.iter().all(|i| !i.element.is_empty() && !i.fix.is_empty() && i.time_s >= 0.0));
}

#[test]
fn frozen_while_animated_and_cuts_explained_by_markers() {
    let Some((render, mut s)) = setup(40) else { return };
    add(&mut s, "gradient", "bg", &[], &[]);
    add(&mut s, "shape", "box", &[("dimensions", Value::Vec2([30.0, 30.0]))], &[]);
    key(&mut s, "box", "position", 0, Value::Vec2([-100.0, 0.0]), Interp::Linear);
    key(&mut s, "box", "position", 39, Value::Vec2([100.0, 0.0]), Interp::Linear);
    // The moving box is merged at zero opacity: nothing moves on screen.
    add(&mut s, "merge", "comp", &[("opacity", Value::Number(0.0))], &[("background", "bg"), ("foreground", "box")]);
    let r = check(&render, &s, "comp");
    let frozen = r.issues.iter().find(|i| i.kind == "frozen").expect("frozen reported");
    assert!(frozen.element.contains("box"), "{frozen:?}");
    assert!(!kinds(&r).contains(&"blank"));

    // A hard switch at frame 20 is a jumpy cut until a marker explains it.
    let Some((render, mut s)) = setup(40) else { return };
    add(&mut s, "solid", "plate", &[], &[]);
    add(&mut s, "gradient", "grad", &[], &[]);
    add(&mut s, "merge", "cut", &[], &[("background", "plate"), ("foreground", "grad")]);
    key(&mut s, "cut", "opacity", 0, Value::Number(0.0), Interp::Hold);
    key(&mut s, "cut", "opacity", 20, Value::Number(1.0), Interp::Hold);
    assert!(kinds(&check(&render, &s, "cut")).contains(&"jumpy_cut"));
    s.apply(Command::SetMarker { name: "hit".into(), frame: 20, note: None }, Actor::User).unwrap();
    let r = check(&render, &s, "cut");
    assert!(!kinds(&r).contains(&"jumpy_cut"), "{:?}", kinds(&r));
}

#[test]
fn text_crop_overlap_contrast_style_and_sync() {
    let Some((render, mut s)) = setup(30) else { return };
    let size = ("font_size", Value::Number(36.0));
    add(&mut s, "solid", "paper", &[("color", Value::Vec4([0.9, 0.9, 0.9, 1.0]))], &[]);
    add(&mut s, "text", "title", &[("text", Value::String("HELLO".into())), size.clone(), ("color", Value::Vec4([0.85, 0.85, 0.85, 1.0]))], &[]);
    add(&mut s, "text", "sub", &[("text", Value::String("HELLO".into())), size.clone(), ("color", BLACK)], &[]);
    add(&mut s, "text", "edge", &[("text", Value::String("EDGE".into())), size, ("position", Value::Vec2([150.0, 60.0])), ("color", BLACK)], &[]);
    add(&mut s, "merge", "m1", &[], &[("background", "paper"), ("foreground", "title")]);
    add(&mut s, "merge", "m2", &[], &[("background", "m1"), ("foreground", "sub")]);
    add(&mut s, "merge", "m3", &[], &[("background", "m2"), ("foreground", "edge")]);
    // Present (for the style rule) but invisible, so it does not darken the
    // pixels behind the text.
    add(&mut s, "drop_shadow", "shadow", &[("opacity", Value::Number(0.0))], &[("source", "m3")]);
    s.apply(
        Command::SetStyle { style: StyleRules { fonts: vec!["Inter".into()], forbidden_kinds: vec!["drop_shadow".into()], ..Default::default() } },
        Actor::User,
    )
    .unwrap();
    s.apply(Command::SetMarker { name: "doc_lands".into(), frame: 10, note: None }, Actor::User).unwrap();
    key(&mut s, "edge", "position", 12, Value::Vec2([150.0, 60.0]), Interp::Linear);
    key(&mut s, "edge", "position", 29, Value::Vec2([150.0, 60.0]), Interp::Linear);

    let r = check(&render, &s, "shadow");
    let k = kinds(&r);
    assert!(r.issues.iter().any(|i| i.kind == "text_cropped" && i.element.contains("edge")), "{k:?}");
    assert!(r.issues.iter().any(|i| i.kind == "text_overlap" && i.element.contains("title") && i.element.contains("sub")), "{k:?}");
    assert!(r.issues.iter().any(|i| i.kind == "low_contrast" && i.element.contains("title")), "{k:?}");
    assert!(!r.issues.iter().any(|i| i.kind == "low_contrast" && i.element.contains("edge")), "black on light grey is readable: {}", r.sections["text"]);
    assert!(k.contains(&"style_forbidden_kind") && k.contains(&"style_font"), "{k:?}");
    let sync = r.issues.iter().find(|i| i.kind == "sync").expect("sync reported");
    assert!(sync.message.contains("67 ms after marker doc_lands"), "{}", sync.message);
    assert!(r.sections.contains_key("sync") && r.sections.contains_key("picture") && r.sections.contains_key("text"));
}

#[test]
fn contact_sheet_labels_every_cell() {
    let Some((render, mut s)) = setup(48) else { return };
    add(&mut s, "solid", "plate", &[("color", Value::Vec4([0.2, 0.4, 0.8, 1.0]))], &[]);
    let a = SheetArg {
        node: Some("plate".into()),
        start: TimeSpec { frame: Some(0), ..Default::default() },
        end: TimeSpec { time: Some(1.5), ..Default::default() },
        step: Some(9),
        columns: Some(3),
        thumb_width: Some(96),
    };
    let t = std::time::Instant::now();
    let sheet = contact_sheet(&render, Arc::new(s.project().clone()), None, "plate", &a).unwrap();
    assert_eq!(sheet.frames, vec![0, 9, 18, 27, 36, 45]);
    assert_eq!(sheet.image.width(), 3 * (96 + 6) + 6);
    assert!(t.elapsed().as_secs_f64() < 10.0);
    // Each label strip has light text pixels.
    let th = 54; // 96 px wide at 16:9
    for row in 0..2u32 {
        let y0 = 6 + row * (th + 22 + 6) + th;
        let lit = (0..sheet.image.width()).flat_map(|x| (y0..y0 + 22).map(move |y| (x, y))).filter(|(x, y)| sheet.image.get_pixel(*x, *y)[0] > 150).count();
        assert!(lit > 50, "row {row} labels missing ({lit} lit pixels)");
    }
}

#[test]
fn hidden_text_is_not_low_contrast() {
    let Some((render, mut s)) = setup(10) else { return };
    add(&mut s, "solid", "night", &[("color", Value::Vec4([0.02, 0.02, 0.02, 1.0]))], &[]);
    // Big enough that glyph cores are measured from the rendered pixels.
    add(&mut s, "text", "title", &[("text", Value::String("HI".into())), ("font_size", Value::Number(110.0)), ("color", Value::Vec4([0.9, 0.9, 0.9, 1.0]))], &[]);
    // A wipe mask closed for the whole range: the title is never shown.
    add(&mut s, "rect_mask", "wipe", &[("dimensions", Value::Vec2([0.0, 160.0])), ("feather", Value::Number(20.0)), ("expansion", Value::Number(-10.0))], &[]);
    add(&mut s, "merge", "m", &[], &[("background", "night"), ("foreground", "title"), ("mask", "wipe")]);
    let r = check(&render, &s, "m");
    assert!(!r.issues.iter().any(|i| i.kind == "low_contrast"), "masked-out text is not a contrast problem: {:?}", kinds(&r));
}

#[test]
fn text_fading_out_through_a_merge_is_not_low_contrast() {
    let Some((render, mut s)) = setup(30) else { return };
    add(&mut s, "solid", "paper", &[("color", WHITE)], &[]);
    add(&mut s, "shape", "bubble", &[("dimensions", Value::Vec2([300.0, 140.0])), ("fill_color", Value::Vec4([0.05, 0.2, 0.9, 1.0]))], &[]);
    add(&mut s, "text", "msg", &[("text", Value::String("HI".into())), ("font_size", Value::Number(110.0)), ("color", WHITE)], &[]);
    add(&mut s, "merge", "bubble_over", &[], &[("background", "paper"), ("foreground", "bubble")]);
    add(&mut s, "merge", "msg_over", &[], &[("background", "bubble_over"), ("foreground", "msg")]);
    // Both fade out over the whole range, the way a shot ends.
    for m in ["bubble_over", "msg_over"] {
        s.apply(Command::SetExpression { node: m.into(), param: "opacity".into(), expr: "value * (1 - time)".into() }, Actor::User).unwrap();
    }
    let r = check(&render, &s, "msg_over");
    assert!(!r.issues.iter().any(|i| i.kind == "low_contrast"), "text mid-fade is not a readability problem: {:?}", r.sections["text"]);
    // Without the fade the same layout is readable, and the check still measures it.
    for m in ["bubble_over", "msg_over"] {
        s.apply(Command::ClearExpression { node: m.into(), param: "opacity".into() }, Actor::User).unwrap();
    }
    let r = check(&render, &s, "msg_over");
    assert!(r.sections["text"]["contrast"].as_array().is_some_and(|c| !c.is_empty()), "{}", r.sections["text"]);
}
