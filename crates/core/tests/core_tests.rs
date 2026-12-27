use std::collections::BTreeMap;
use std::sync::Arc;

use kompy_core::*;

fn catalog() -> Arc<Catalog> {
    let float = |name: &str, d: f64, max: f64| ParamSpec {
        name: name.into(),
        label: name.into(),
        ty: ParamType::Float { min: Some(0.0), max: Some(max) },
        default: Value::Number(d),
        doc: String::new(),
    };
    let port = |name: &str| PortSpec { name: name.into(), label: name.into(), doc: String::new(), ty: Default::default(), variadic: false };
    Arc::new(Catalog::new([
        NodeKindSpec {
            kind: "solid".into(),
            label: "Solid".into(),
            category: "Input".into(),
            doc: String::new(),
            output: Default::default(),
            inputs: vec![],
            params: vec![ParamSpec {
                name: "color".into(),
                label: "Color".into(),
                ty: ParamType::Color,
                default: Value::Vec4([1.0, 0.0, 0.0, 1.0]),
                doc: String::new(),
            }],
        },
        NodeKindSpec {
            kind: "blur".into(),
            label: "Blur".into(),
            category: "Filter".into(),
            doc: String::new(),
            output: Default::default(),
            inputs: vec![port("source")],
            params: vec![float("radius", 5.0, 500.0)],
        },
    ]))
}

fn add(s: &mut Session, kind: &str, id: &str) {
    s.apply(
        Command::AddNode {
            kind: kind.into(),
            id: Some(id.into()),
            name: None,
            position: None,
            params: BTreeMap::new(),
            inputs: BTreeMap::new(),
        },
        Actor::User,
    )
    .unwrap();
}

#[test]
fn undo_redo_restores_exact_state() {
    let mut s = Session::new(catalog());
    let empty = s.project().clone();
    add(&mut s, "solid", "a");
    add(&mut s, "blur", "b");
    s.apply(Command::Connect { from: "a".into(), to: "b".into(), port: "source".into() }, Actor::Agent("t".into()))
        .unwrap();
    let full = s.project().clone();
    s.apply(Command::DeleteNode { node: "a".into() }, Actor::User).unwrap();
    assert!(s.project().nodes["b"].inputs.is_empty(), "delete removes links into downstream nodes");
    s.undo(Actor::User);
    assert_eq!(s.project(), &full);
    s.undo(Actor::User);
    s.undo(Actor::User);
    s.undo(Actor::User);
    assert_eq!(s.project(), &empty);
    assert!(s.undo(Actor::User).is_none());
    for _ in 0..3 {
        s.redo(Actor::User);
    }
    assert_eq!(s.project(), &full);
}

#[test]
fn batch_is_atomic_and_one_undo_step() {
    let mut s = Session::new(catalog());
    let bad = Command::Batch {
        commands: vec![
            Command::AddNode {
                kind: "solid".into(),
                id: Some("a".into()),
                name: None,
                position: None,
                params: BTreeMap::new(),
                inputs: BTreeMap::new(),
            },
            Command::SetParam { node: "a".into(), param: "radius".into(), value: Param::Static(Value::Number(1.0)) },
        ],
    };
    let e = s.apply(bad, Actor::User).unwrap_err();
    assert!(e.0.contains("batch command 1"), "{e}");
    assert!(e.0.contains("valid params: color"), "{e}");
    assert!(s.project().nodes.is_empty(), "failed batch leaves no trace");

    let good = Command::Batch {
        commands: vec![
            Command::AddNode {
                kind: "solid".into(),
                id: Some("a".into()),
                name: None,
                position: None,
                params: BTreeMap::new(),
                inputs: BTreeMap::new(),
            },
            Command::AddNode {
                kind: "blur".into(),
                id: Some("b".into()),
                name: None,
                position: None,
                params: BTreeMap::new(),
                inputs: [("source".to_string(), "a".to_string())].into(),
            },
        ],
    };
    s.apply(good, Actor::User).unwrap();
    assert_eq!(s.project().nodes.len(), 2);
    assert_eq!(s.history().len(), 1);
    s.undo(Actor::User);
    assert!(s.project().nodes.is_empty());
}

#[test]
fn errors_explain_what_is_valid() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    let e = s
        .apply(Command::SetParam { node: "b".into(), param: "radius".into(), value: Param::Static(Value::Number(900.0)) }, Actor::User)
        .unwrap_err();
    assert!(e.0.contains("in [0, 500]") && e.0.contains("900"), "{e}");
    let e = s.apply(Command::Connect { from: "b".into(), to: "b".into(), port: "src".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("has inputs: source"), "{e}");
    let e = s.apply(Command::Connect { from: "b".into(), to: "b".into(), port: "source".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("cycle"), "{e}");
    let e = s
        .apply(
            Command::AddNode { kind: "nope".into(), id: None, name: None, position: None, params: BTreeMap::new(), inputs: BTreeMap::new() },
            Actor::User,
        )
        .unwrap_err();
    assert!(e.0.contains("valid kinds: blur, solid"), "{e}");
}

#[test]
fn merge_key_coalesces_drags() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    for r in [1.0, 2.0, 3.0] {
        s.apply_merging(
            Command::SetParam { node: "b".into(), param: "radius".into(), value: Param::Static(Value::Number(r)) },
            Actor::User,
            Some("drag".into()),
        )
        .unwrap();
    }
    assert_eq!(s.history().len(), 2);
    s.undo(Actor::User);
    assert_eq!(s.project().nodes["b"].params["radius"], Param::Static(Value::Number(5.0)));
}

#[test]
fn keyframes_interpolate() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    let key = |frame, v: f64, interp| Command::SetKeyframe {
        node: "b".into(),
        param: "radius".into(),
        frame,
        value: Value::Number(v),
        interp: Some(interp),
        ease: None,
    };
    s.apply(key(10, 0.0, Interp::Linear), Actor::User).unwrap();
    s.apply(key(20, 100.0, Interp::Hold), Actor::User).unwrap();
    s.apply(key(30, 0.0, Interp::Linear), Actor::User).unwrap();
    let p = &s.project().nodes["b"].params["radius"];
    assert_eq!(p.value_at(0.0), Value::Number(0.0));
    assert_eq!(p.value_at(15.0), Value::Number(50.0));
    assert_eq!(p.value_at(25.0), Value::Number(100.0), "hold");
    assert_eq!(p.value_at(99.0), Value::Number(0.0));
    // bezier ease is symmetric about the midpoint
    assert!((anim::cubic_ease([0.42, 0.0, 0.58, 1.0], 0.5) - 0.5).abs() < 1e-6);
    assert!(anim::cubic_ease([0.42, 0.0, 0.58, 1.0], 0.25) < 0.25);
    s.apply(Command::DeleteKeyframe { node: "b".into(), param: "radius".into(), frame: 10 }, Actor::User).unwrap();
    s.apply(Command::DeleteKeyframe { node: "b".into(), param: "radius".into(), frame: 20 }, Actor::User).unwrap();
    s.apply(Command::DeleteKeyframe { node: "b".into(), param: "radius".into(), frame: 30 }, Actor::User).unwrap();
    assert_eq!(s.project().nodes["b"].params["radius"], Param::Static(Value::Number(0.0)));
}

#[test]
fn project_round_trips_through_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new(catalog());
    add(&mut s, "solid", "a");
    add(&mut s, "blur", "b");
    s.apply(Command::Connect { from: "a".into(), to: "b".into(), port: "source".into() }, Actor::User).unwrap();
    s.apply(
        Command::SetKeyframe { node: "b".into(), param: "radius".into(), frame: 3, value: Value::Number(0.1), interp: None, ease: None },
        Actor::User,
    )
    .unwrap();
    s.apply(
        Command::SetSettings { settings: Settings { frame_rate: Rational::new(24000, 1001), ..Default::default() } },
        Actor::User,
    )
    .unwrap();
    s.save(Some(dir.path())).unwrap();
    let text = std::fs::read_to_string(dir.path().join("project.json")).unwrap();
    assert!(text.contains("\"num\": 24000"), "rational frame rate is stored exactly");
    assert!(text.contains("\"radius\""));
    let loaded = Session::open(catalog(), dir.path()).unwrap();
    assert_eq!(loaded.project(), s.project());
    // Saving again produces byte-identical output (stable ordering).
    assert_eq!(file::to_json(loaded.project()), text);
}

#[test]
fn refuses_future_schema() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.json"), r#"{"schema": 99, "settings": {}}"#).unwrap();
    let e = file::load(dir.path()).unwrap_err().to_string();
    assert!(e.contains("schema 99"), "{e}");
}

#[test]
fn subscribers_see_agent_edits() {
    let mut s = Session::new(catalog());
    let rx = s.subscribe();
    add(&mut s, "solid", "a");
    s.apply(
        Command::SetParam { node: "a".into(), param: "color".into(), value: Param::Static(Value::Vec4([0.0, 1.0, 0.0, 1.0])) },
        Actor::Agent("claude".into()),
    )
    .unwrap();
    let evs: Vec<Event> = rx.try_iter().collect();
    assert_eq!(evs.len(), 2);
    assert_eq!(evs[1].actor, Actor::Agent("claude".into()));
    assert_eq!(evs[1].touched, vec!["a".to_string()]);
    assert_eq!(s.last_actor_of("a"), Some(&Actor::Agent("claude".into())));
}

#[test]
fn media_paths_are_stored_relative() {
    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("a/proj.kompy");
    std::fs::create_dir_all(proj.join("media")).unwrap();
    std::fs::create_dir_all(root.path().join("b")).unwrap();
    std::fs::write(proj.join("media/x.png"), b"").unwrap();
    std::fs::write(root.path().join("b/y.png"), b"").unwrap();
    assert_eq!(file::relative_to(&proj.join("media/x.png"), &proj), std::path::Path::new("media/x.png"));
    assert_eq!(file::relative_to(&root.path().join("b/y.png"), &proj), std::path::Path::new("../../b/y.png"));
}

#[test]
fn path_policy_allows_project_and_approved_paths_only() {
    use kompy_core::policy::{Approvals, PathPolicy};
    let root = tempfile::tempdir().unwrap();
    let proj = root.path().join("proj");
    let approved = root.path().join("footage");
    std::fs::create_dir_all(proj.join("media")).unwrap();
    std::fs::create_dir_all(&approved).unwrap();
    let file = root.path().join("cfg/approved_paths.json");
    let mut policy = PathPolicy::new(Some(&proj));
    policy.approvals_file = file.clone();
    policy.approvals = Approvals::load_from(&file);
    // Inside the project: stored relative.
    assert_eq!(policy.check("media/a.png").unwrap(), std::path::Path::new("media/a.png"));
    assert_eq!(policy.check(&proj.join("media/a.png").to_string_lossy()).unwrap(), std::path::Path::new("media/a.png"));
    // Escapes are refused with guidance.
    let e = policy.check("../footage/x.mov").unwrap_err();
    assert!(e.contains("not allowed") && e.contains(&file.display().to_string()), "{e}");
    assert!(policy.check("/etc/passwd").is_err());
    // After the person approves a folder, files in it are allowed (absolute).
    Approvals::approve(&file, &approved).unwrap();
    policy.approvals = Approvals::load_from(&file);
    let ok = policy.check("../footage/x.mov").unwrap();
    assert!(ok.is_absolute() && ok.ends_with("footage/x.mov"), "{}", ok.display());
    // A sibling with a shared prefix is not inside the approved folder.
    assert!(policy.check(&root.path().join("footage2/y.mov").to_string_lossy()).is_err());
}

#[test]
fn move_keyframes_shifts_atomically_and_refuses_collisions() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    for (f, v) in [(0, 1.0), (10, 2.0), (20, 3.0)] {
        s.apply(
            Command::SetKeyframe { node: "b".into(), param: "radius".into(), frame: f, value: Value::Number(v), interp: None, ease: None },
            Actor::User,
        )
        .unwrap();
    }
    s.apply(Command::MoveKeyframes { node: "b".into(), param: "radius".into(), frames: vec![10, 20], delta: 5 }, Actor::User).unwrap();
    let frames: Vec<i64> = s.project().nodes["b"].params["radius"].keys().iter().map(|k| k.frame).collect();
    assert_eq!(frames, vec![0, 15, 25]);
    let before = s.project().clone();
    let e = s
        .apply(Command::MoveKeyframes { node: "b".into(), param: "radius".into(), frames: vec![15], delta: -15 }, Actor::User)
        .unwrap_err();
    assert!(e.0.contains("two keyframes on frame 0"), "{e}");
    assert_eq!(s.project(), &before, "failed move changes nothing");
    let e = s.apply(Command::MoveKeyframes { node: "b".into(), param: "radius".into(), frames: vec![7], delta: 1 }, Actor::User).unwrap_err();
    assert!(e.0.contains("keyframes are at 0, 15, 25"), "{e}");
    s.undo(Actor::User);
    let frames: Vec<i64> = s.project().nodes["b"].params["radius"].keys().iter().map(|k| k.frame).collect();
    assert_eq!(frames, vec![0, 10, 20]);
}

#[test]
fn ease_handles_round_trip() {
    let e = [0.25, 0.1, 0.75, 0.9];
    let [a, b] = anim::ease_handles(e, 10.0, 2.0, 30.0, 6.0);
    assert_eq!(a, (15.0, 2.4));
    assert_eq!(b, (25.0, 5.6));
    let (x, y) = anim::ease_point_from_handle(a.0, a.1, 10.0, 2.0, 30.0, 6.0, 1.0);
    assert!((x - 0.25).abs() < 1e-12 && (y - 0.1).abs() < 1e-12);
    // x clamps to [0, 1]; flat segments fall back to the visible range.
    assert_eq!(anim::ease_point_from_handle(50.0, 2.0, 10.0, 2.0, 30.0, 6.0, 1.0).0, 1.0);
    assert_eq!(anim::ease_point_from_handle(20.0, 4.0, 10.0, 3.0, 30.0, 3.0, 2.0), (0.5, 0.5));
    // Presets ease as named: in starts slow, out ends slow.
    assert!(anim::cubic_ease(anim::EASE_IN, 0.25) < 0.25);
    assert!(anim::cubic_ease(anim::EASE_OUT, 0.25) > 0.25);
}

#[test]
fn markers_tempo_and_project_level_undo() {
    let mut s = Session::new(catalog());
    s.apply(Command::SetMarker { name: "doc_lands".into(), frame: 48, note: Some("doc hits the desk".into()) }, Actor::User).unwrap();
    s.apply(Command::SetMarker { name: "doc_lands".into(), frame: 60, note: None }, Actor::Agent("a".into())).unwrap();
    assert_eq!(s.project().marker_frame("doc_lands"), Some(60));
    assert_eq!(s.project().markers["doc_lands"].note, "doc hits the desk");
    // Undo covers project-level data, not just nodes.
    s.undo(Actor::User);
    assert_eq!(s.project().marker_frame("doc_lands"), Some(48));
    s.undo(Actor::User);
    assert!(s.project().markers.is_empty());
    let e = s.apply(Command::SetMarker { name: "has space".into(), frame: 1, note: None }, Actor::User).unwrap_err();
    assert!(e.0.contains("doc_lands"), "{e}");
    let e = s.apply(Command::DeleteMarker { name: "nope".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("markers: (none)"), "{e}");

    // 96 BPM at 60 fps: 37.5 frames per beat; bar 2 beat 1 is beat 4.
    let st = Settings { frame_rate: Rational::new(60, 1), tempo: Tempo { bpm: 96.0, beats_per_bar: 4, offset: 0 }, ..Default::default() };
    assert!((st.frames_per_beat() - 37.5).abs() < 1e-9);
    assert_eq!(st.bars_beats(150.0), (2, 1, 0.0));
    assert!((st.frame_at_bar_beat(2, 1.0) - 150.0).abs() < 1e-9);
    let (bar, beat, frac) = st.bars_beats(170.0);
    assert_eq!((bar, beat), (2, 1));
    assert!((frac - 20.0 / 37.5).abs() < 1e-9);
}


#[test]
fn audio_clips_follow_markers_and_undo() {
    let mut s = Session::new(catalog());
    s.apply(Command::SetMarker { name: "doc_lands".into(), frame: 100, note: None }, Actor::User).unwrap();
    let clip = AudioClip {
        id: String::new(),
        name: String::new(),
        file: "media/vo_01.wav".into(),
        role: AudioRole::Voice,
        start: -6,
        marker: Some("doc_lands".into()),
        source_in: 0.0,
        source_out: None,
        gain_db: 0.0,
        fade_in: 0.0,
        fade_out: 0.0,
        muted: false,
    };
    s.apply(Command::AddAudio { clip }, Actor::Agent("voice".into())).unwrap();
    let c = &s.project().audio[0];
    assert!(c.id.starts_with("a_"));
    assert_eq!(c.name, "vo_01");
    assert_eq!(c.start_frame(s.project()), Some(94));
    s.apply(Command::SetMarker { name: "doc_lands".into(), frame: 160, note: None }, Actor::User).unwrap();
    assert_eq!(s.project().audio[0].start_frame(s.project()), Some(154));
    s.apply(Command::RenameMarker { name: "doc_lands".into(), to: "doc_hits".into() }, Actor::User).unwrap();
    assert_eq!(s.project().audio[0].marker.as_deref(), Some("doc_hits"));
    s.apply(Command::DeleteMarker { name: "doc_hits".into() }, Actor::User).unwrap();
    assert_eq!(s.project().audio[0].marker, None);
    assert_eq!(s.project().audio[0].start_frame(s.project()), Some(154));
    s.undo(Actor::User);
    assert_eq!(s.project().audio[0].marker.as_deref(), Some("doc_hits"));
    s.apply(Command::MoveAudio { clip: "vo_01".into(), start: 200, marker: None }, Actor::User).unwrap();
    assert_eq!(s.project().audio[0].start_frame(s.project()), Some(200));
    let patch = AudioPatch { gain_db: Some(-3.0), source_in: Some(0.25), source_out: Some(Some(1.5)), ..Default::default() };
    s.apply(Command::SetAudio { clip: "vo_01".into(), patch }, Actor::User).unwrap();
    assert_eq!(s.project().audio[0].gain_db, -3.0);
    let e = s.apply(Command::SetAudio { clip: "vo_01".into(), patch: AudioPatch { gain_db: Some(90.0), ..Default::default() } }, Actor::User).unwrap_err();
    assert!(e.0.contains("-60 to 24 dB"), "{e}");
    let e = s.apply(Command::SetAudio { clip: "vo_01".into(), patch: AudioPatch { source_out: Some(Some(0.1)), ..Default::default() } }, Actor::User).unwrap_err();
    assert!(e.0.contains("must be after source_in"), "{e}");
    let e = s.apply(Command::MoveAudio { clip: "vo_01".into(), start: 0, marker: Some("nope".into()) }, Actor::User).unwrap_err();
    assert!(e.0.contains("no marker named \"nope\""), "{e}");
    let e = s.apply(Command::RemoveAudio { clip: "ghost".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("vo_01"), "{e}");
    let p: AudioPatch = serde_json::from_str(r#"{"marker": null, "muted": true}"#).unwrap();
    assert_eq!(p.marker, Some(None));
    assert_eq!(p.gain_db, None);
    while s.undo(Actor::User).is_some() {}
    assert!(s.project().audio.is_empty());
}

#[test]
fn expressions_survive_key_edits_round_trip_and_undo() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    s.apply(Command::SetExpression { node: "b".into(), param: "radius".into(), expr: "value * 2".into() }, Actor::User).unwrap();
    // Keyframing under an expression keeps the expression; keys are its base.
    let key = |frame, v: f64| Command::SetKeyframe { node: "b".into(), param: "radius".into(), frame, value: Value::Number(v), interp: None, ease: None };
    s.apply(key(0, 1.0), Actor::User).unwrap();
    s.apply(key(10, 3.0), Actor::User).unwrap();
    let p = &s.project().nodes["b"].params["radius"];
    assert_eq!(p.expression(), Some("value * 2"));
    assert_eq!(p.keys().len(), 2);
    assert_eq!(p.value_at(5.0), Value::Number(2.0), "value_at is the base (expressions run in kompy-script)");
    s.apply(Command::DeleteKeyframe { node: "b".into(), param: "radius".into(), frame: 0 }, Actor::User).unwrap();
    s.apply(Command::DeleteKeyframe { node: "b".into(), param: "radius".into(), frame: 10 }, Actor::User).unwrap();
    let p = &s.project().nodes["b"].params["radius"];
    assert_eq!(p.expression(), Some("value * 2"), "removing the last key keeps the expression");
    assert_eq!(p.base(), &Param::Static(Value::Number(3.0)));

    // project.json keeps it readable and round-trips it.
    let json = file::to_json(s.project());
    assert!(json.contains("\"expr\": \"value * 2\""), "{json}");
    assert_eq!(&file::from_json(&json, std::path::Path::new("p")).unwrap(), s.project());

    s.apply(Command::ClearExpression { node: "b".into(), param: "radius".into() }, Actor::User).unwrap();
    assert_eq!(s.project().nodes["b"].params["radius"], Param::Static(Value::Number(3.0)));
    s.undo(Actor::User);
    assert_eq!(s.project().nodes["b"].params["radius"].expression(), Some("value * 2"));

    // Only animatable params take expressions; empty ones are refused.
    add(&mut s, "solid", "c");
    let e = s.apply(Command::SetExpression { node: "b".into(), param: "radius".into(), expr: "  ".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("empty"), "{e}");
    let e = s.apply(Command::ClearExpression { node: "c".into(), param: "color".into() }, Actor::User).unwrap_err();
    assert!(e.0.contains("has no expression"), "{e}");
}

#[test]
fn variadic_ports_append_and_validate() {
    let layers = PortSpec { name: "layers".into(), label: "Layers".into(), doc: String::new(), ty: Default::default(), variadic: true };
    let spec = NodeKindSpec {
        kind: "stack".into(),
        label: "Stack".into(),
        category: "Timeline".into(),
        doc: String::new(),
        inputs: vec![layers],
        params: vec![],
        output: Default::default(),
    };
    assert!(spec.input("layers.12").is_some());
    assert!(spec.input("layers.x").is_none() && spec.input("layers.").is_none() && spec.input("other.0").is_none());
    let mut connected: std::collections::BTreeMap<String, ()> = Default::default();
    assert_eq!(spec.concrete_port("layers", &connected), "layers.0");
    connected.insert("layers.0".into(), ());
    connected.insert("layers.10".into(), ());
    connected.insert("layers.2".into(), ());
    assert_eq!(spec.concrete_port("layers", &connected), "layers.11", "appends after the highest index");
    assert_eq!(spec.ports(&connected), ["layers.0", "layers.2", "layers.10"], "numeric order, not string order");
}

#[test]
fn stack_clocks_follow_the_strips_that_hold_them() {
    let mut p = Project::default();
    let node = |id: &str, kind: &str, inputs: &[(&str, &str)], time: Option<TimeRange>| Node {
        id: id.into(),
        kind: kind.into(),
        name: id.into(),
        position: [0.0, 0.0],
        params: Default::default(),
        inputs: inputs.iter().map(|(k, v)| (k.to_string(), Link::to(*v))).collect(),
        time,
        bypass: false,
        overrides: Default::default(),
        locked: false,
    };
    // main <- outer_strip(20..60, offset 20) <- outer <- inner_strip(5..15, offset 5) <- inner
    for n in [
        node("inner", "stack", &[], None),
        node("inner_strip", "strip", &[("source", "inner")], Some(TimeRange { start: 5, end: 15, offset: 5 })),
        node("outer", "stack", &[("layers.0", "inner_strip")], None),
        node("outer_strip", "strip", &[("source", "outer")], Some(TimeRange { start: 20, end: 60, offset: 20 })),
        node("main", "stack", &[("layers.0", "outer_strip")], None),
    ] {
        p.nodes.insert(n.id.clone(), n);
    }
    assert_eq!(p.parent_stack("outer_strip").map(|n| n.id.as_str()), Some("main"));
    assert_eq!(p.stack_frame("main", 33), Some(33));
    assert_eq!(p.stack_frame("outer", 33), Some(13));
    assert_eq!(p.stack_frame("inner", 33), Some(8), "33 - 20 - 5");
    assert_eq!(p.stack_frame("outer", 10), None, "outer strip not showing yet");
    assert_eq!(p.stack_frame("inner", 22), None, "outer at 2: inner strip not showing yet");
    assert_eq!((p.stack_offset("main"), p.stack_offset("outer"), p.stack_offset("inner")), (0, 20, 25));
}

#[test]
fn command_ops_list_matches_the_enum() {
    for op in kompy_core::COMMAND_OPS {
        let e = serde_json::from_value::<Command>(serde_json::json!({"op": op})).err();
        let msg = e.map(|e| e.to_string()).unwrap_or_default();
        assert!(!msg.contains("unknown variant"), "{op} is not a Command op: {msg}");
    }
    let e = serde_json::from_value::<Command>(serde_json::json!({"op": "nope"})).unwrap_err().to_string();
    let listed = e.split("expected one of").nth(1).unwrap_or_default().matches('`').count() / 2;
    assert_eq!(listed, kompy_core::COMMAND_OPS.len(), "COMMAND_OPS covers every variant: {e}");
}

#[test]
fn schema_1_colors_migrate_to_acescg_and_nothing_else_moves() {
    let text = r#"{"schema": 1, "settings": {"width": 64, "height": 36, "frame_rate": {"num": 30, "den": 1}, "duration": 10},
        "nodes": {"s": {"id": "s", "kind": "solid", "name": "S", "position": [0, 0],
            "params": {
                "color": [1.0, 0.0, 0.0, 0.5],
                "tint": {"keys": [{"id": "k_1", "frame": 0, "value": [0.0, 1.0, 0.0, 1.0], "ease": [0.1, 0.2, 0.3, 0.4], "interp": "bezier"}]},
                "glow": {"expr": "value", "base": [0.0, 0.0, 1.0, 1.0]},
                "position": [10.0, 20.0],
                "size": 4.0
            },
            "overrides": {"vertical": {"color": [1.0, 1.0, 1.0, 1.0]}}},
            "v": {"id": "v", "kind": "video", "name": "V", "position": [0, 0], "params": {"colorspace": "bt709"}},
            "a": {"id": "a", "kind": "image", "name": "A", "position": [0, 0], "params": {"colorspace": "auto"}}},
        "style": {"palette": [[1.0, 0.0, 0.0, 1.0]]}}"#;
    let p = kompy_core::file::from_json(text, std::path::Path::new("project.json")).unwrap();
    assert_eq!(p.schema, kompy_core::model::SCHEMA_VERSION);
    let n = &p.nodes["s"];
    let close = |a: [f64; 4], b: [f64; 4]| a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 1e-4);
    let red = [0.6130974, 0.0701937, 0.0206156];
    assert!(close(n.param_at("color", 0.0).unwrap().as_vec4().unwrap(), [red[0], red[1], red[2], 0.5]), "static color, alpha kept");
    let tint = &n.params["tint"].keys()[0];
    assert!(close(tint.value.as_vec4().unwrap(), [0.3395231, 0.9163539, 0.1095698, 1.0]), "keyframed color");
    assert_eq!(tint.ease, [0.1, 0.2, 0.3, 0.4], "eases are not colors");
    assert!(close(n.params["glow"].value_at(0.0).as_vec4().unwrap(), [0.0473795, 0.0134524, 0.8698147, 1.0]), "color under an expression");
    assert!(close(n.overrides["vertical"]["color"].value_at(0.0).as_vec4().unwrap(), [1.0, 1.0, 1.0, 1.0]), "white stays white");
    assert_eq!(n.param_at("position", 0.0).unwrap().as_vec2(), Some([10.0, 20.0]));
    assert!(close(p.style.palette[0], [red[0], red[1], red[2], 1.0]), "palette rules");
    // The old one-value colorspace splits into a transfer and a gamut.
    let v = &p.nodes["v"];
    assert_eq!(v.param_at("input_transfer", 0.0).unwrap().as_str(), Some("rec709"));
    assert_eq!(v.param_at("input_gamut", 0.0).unwrap().as_str(), Some("rec709"));
    assert!(!v.params.contains_key("colorspace"));
    let a = &p.nodes["a"];
    assert!(!a.params.contains_key("colorspace") && !a.params.contains_key("input_transfer"), "auto: both halves keep their auto defaults");
}
