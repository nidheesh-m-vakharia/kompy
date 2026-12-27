use std::time::{Duration, Instant};

use kompy_core::{Project, Value};
use kompy_script::ScriptEngine;

/// A project at 30 fps with nodes whose params carry the given expressions.
fn project(json_nodes: &str) -> Project {
    let text = format!(
        r#"{{"schema": 1, "settings": {{"width": 640, "height": 360, "frame_rate": {{"num": 30, "den": 1}}, "duration": 120}},
            "markers": {{"doc_lands": {{"frame": 45}}}},
            "nodes": {json_nodes}}}"#
    );
    kompy_core::file::from_json(&text, std::path::Path::new("test")).unwrap()
}

fn num(v: Value) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn expressions_read_time_value_and_helpers() {
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "Blur", "position": [0, 0],
               "params": {"radius": {"expr": "value + time * 10", "base": 5}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    assert_eq!(num(e.resolve(&p, "a", "radius", 0.0).unwrap()), 5.0);
    assert_eq!(num(e.resolve(&p, "a", "radius", 30.0).unwrap()), 15.0);
    // Statements: the last statement's value is the result.
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "Blur", "position": [0, 0],
               "params": {"radius": {"expr": "let s = 2;\nconst k = clamp(time, 0, 1);\nvalue * s * k", "base": 4}}}}"#,
    );
    assert_eq!(num(e.resolve(&p, "a", "radius", 15.0).unwrap()), 4.0);
    assert_eq!(num(e.resolve(&p, "a", "radius", 60.0).unwrap()), 8.0);
}

#[test]
fn wiggle_is_deterministic_and_bounded() {
    let p = project(
        r#"{"t": {"id": "t", "kind": "text", "name": "Title", "position": [0, 0],
               "params": {"position": {"expr": "wiggle(3, 20)", "base": [100, 50]}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    let mut moved = false;
    for f in 0..120 {
        let a = e.resolve(&p, "t", "position", f as f64).unwrap().as_vec2().unwrap();
        let b = ScriptEngine::new().unwrap().resolve(&p, "t", "position", f as f64).unwrap().as_vec2().unwrap();
        assert_eq!(a, b, "same frame, same value, in any engine");
        assert!((a[0] - 100.0).abs() <= 20.0 + 1e-9 && (a[1] - 50.0).abs() <= 20.0 + 1e-9, "frame {f}: {a:?}");
        moved |= (a[0] - 100.0).abs() > 1.0;
    }
    assert!(moved, "it actually wiggles");
}

#[test]
fn param_links_other_layers_and_detects_cycles() {
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "Leader", "position": [0, 0],
               "params": {"radius": {"keys": [{"id": "k1", "frame": 0, "value": 0}, {"id": "k2", "frame": 30, "value": 30}]}}},
            "b": {"id": "b", "kind": "blur", "name": "Follower", "position": [0, 0],
               "params": {"radius": {"expr": "param('Leader', 'radius') * 2", "base": 0}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    assert_eq!(num(e.resolve(&p, "b", "radius", 15.0).unwrap()), 30.0);
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "A", "position": [0, 0],
               "params": {"radius": {"expr": "param('B', 'radius') + 1", "base": 0}}},
            "b": {"id": "b", "kind": "blur", "name": "B", "position": [0, 0],
               "params": {"radius": {"expr": "param('A', 'radius') + 1", "base": 0}}}}"#,
    );
    let err = e.resolve(&p, "a", "radius", 0.0).unwrap_err().to_string();
    assert!(err.contains("cycle") && err.contains("A.radius -> B.radius -> A.radius"), "{err}");
    let err = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "A", "position": [0, 0], "params": {"radius": {"expr": "param('Nope', 'radius')", "base": 0}}}}"#,
    );
    let msg = e.resolve(&err, "a", "radius", 0.0).unwrap_err().to_string();
    assert!(msg.contains("no node named \"Nope\"") && msg.contains("nodes: A"), "{msg}");
}

#[test]
fn value_at_time_loops_and_markers() {
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "A", "position": [0, 0], "time": {"start": 30, "end": 90},
               "params": {"radius": {"expr": "loopCycle()", "base": {"keys": [{"id": "k1", "frame": 0, "value": 0}, {"id": "k2", "frame": 30, "value": 30}]}}}},
            "m": {"id": "m", "kind": "blur", "name": "M", "position": [0, 0], "time": {"start": 30, "end": 90},
               "params": {"radius": {"expr": "markers.doc_lands.frame + valueAtTime(0.5) + self.progress", "base": {"keys": [{"id": "k1", "frame": 0, "value": 0}, {"id": "k2", "frame": 30, "value": 30}]}}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    // Keys span frames 0..30; frame 40 loops back to frame 10.
    assert!((num(e.resolve(&p, "a", "radius", 40.0).unwrap()) - 10.0).abs() < 1e-9);
    // 45 (marker) + 15 (value at 0.5 s) + progress 0.5 at frame 60 of 30..90.
    assert!((num(e.resolve(&p, "m", "radius", 60.0).unwrap()) - 60.5).abs() < 1e-9);
}

#[test]
fn results_are_type_checked() {
    let p = project(
        r#"{"t": {"id": "t", "kind": "text", "name": "Title", "position": [0, 0],
               "params": {"position": {"expr": "42", "base": [0, 0]}, "color": {"expr": "[1, 0, 0]", "base": [0, 0, 0, 0.5]}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    let err = e.resolve(&p, "t", "position", 0.0).unwrap_err().to_string();
    assert!(err.contains("must return a point [x, y], got a") && err.contains("Title (t).position"), "{err}");
    // A 3-element color keeps the base alpha.
    assert_eq!(e.resolve(&p, "t", "color", 0.0).unwrap(), Value::Vec4([1.0, 0.0, 0.0, 0.5]));
}

#[test]
fn errors_say_where_and_runaway_scripts_stop() {
    let p = project(
        r#"{"a": {"id": "a", "kind": "blur", "name": "A", "position": [0, 0], "params": {"radius": {"expr": "let x = 1;\nx + nope", "base": 0}}},
            "b": {"id": "b", "kind": "blur", "name": "B", "position": [0, 0], "params": {"radius": {"expr": "while (true) {}", "base": 0}}},
            "c": {"id": "c", "kind": "blur", "name": "C", "position": [0, 0], "params": {"radius": {"expr": "Math.random()", "base": 0}}},
            "d": {"id": "d", "kind": "blur", "name": "D", "position": [0, 0], "params": {"radius": {"expr": "value +* 2", "base": 0}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    let err = e.resolve(&p, "a", "radius", 0.0).unwrap_err();
    assert!(err.message.contains("nope") && err.message.contains("ReferenceError"), "{err}");
    assert_eq!(err.line, Some(2), "{err:?}");
    e.set_budget(Duration::from_millis(50));
    let t = Instant::now();
    let err = e.resolve(&p, "b", "radius", 0.0).unwrap_err().to_string();
    assert!(err.contains("time budget"), "{err}");
    assert!(t.elapsed() < Duration::from_secs(2));
    let err = e.resolve(&p, "c", "radius", 0.0).unwrap_err().to_string();
    assert!(err.contains("random"), "no Math.random: {err}");
    let err = e.resolve(&p, "d", "radius", 0.0).unwrap_err();
    assert!(err.message.contains("SyntaxError"), "{err}");
    assert_eq!(err.line, Some(1), "{err:?}");
    // The engine keeps working after errors and timeouts.
    let ok = project(r#"{"a": {"id": "a", "kind": "blur", "name": "A", "position": [0, 0], "params": {"radius": {"expr": "1 + 1", "base": 0}}}}"#);
    assert_eq!(num(e.resolve(&ok, "a", "radius", 0.0).unwrap()), 2.0);
    assert!(e.check_syntax("value * 2").is_ok());
    assert_eq!(e.check_syntax("let a = ;").unwrap_err().0, Some(1));
}

#[test]
fn motion_helpers_fade_pop_slide_and_bob() {
    // Layer visible 1 s to 3 s (frames 30..90) at 30 fps.
    let p = project(
        r#"{"a": {"id": "a", "kind": "merge", "name": "Over", "position": [0, 0], "time": {"start": 30, "end": 90},
               "params": {"opacity": {"expr": "fade(0.5, 0.25)", "base": 1}}},
            "b": {"id": "b", "kind": "merge", "name": "Over2", "position": [0, 0],
               "params": {"opacity": {"expr": "fade(1, 1, 3, 0)", "base": 0.8}}},
            "t": {"id": "t", "kind": "transform", "name": "T", "position": [0, 0], "time": {"start": 30, "end": 90},
               "params": {"scale_xy": {"expr": "popIn()", "base": [1, 1]},
                          "translate": {"expr": "slideIn([0, 40])", "base": [10, 0]},
                          "rotate": {"expr": "bob(1, 8)", "base": 0}}}}"#,
    );
    let e = ScriptEngine::new().unwrap();
    let at = |node: &str, param: &str, frame: f64| e.resolve(&p, node, param, frame).unwrap();
    assert_eq!(num(at("a", "opacity", 30.0)), 0.0, "fade starts at the in point");
    assert!((num(at("a", "opacity", 37.5)) - 0.5).abs() < 1e-9, "halfway through a 0.5 s fade-in");
    assert_eq!(num(at("a", "opacity", 60.0)), 1.0);
    assert!((num(at("a", "opacity", 86.25)) - 0.5).abs() < 1e-9, "halfway through a 0.25 s fade-out");
    assert!((num(at("b", "opacity", 45.0)) - 0.4).abs() < 1e-9, "explicit times scale the base value");
    assert_eq!(num(at("b", "opacity", 100.0)), 0.8, "an out duration of 0 skips the fade-out");
    assert_eq!(at("t", "scale_xy", 30.0), Value::Vec2([0.0, 0.0]), "popIn starts at 0");
    let Value::Vec2(s) = at("t", "scale_xy", 36.0) else { panic!() };
    assert!(s[0] > 1.0, "springs past 1: {s:?}");
    assert_eq!(at("t", "translate", 30.0), Value::Vec2([10.0, 40.0]), "slideIn starts at the offset");
    assert_eq!(at("t", "translate", 60.0), Value::Vec2([10.0, 0.0]), "and settles on value");
    assert!((num(at("t", "rotate", 7.5)) - 8.0).abs() < 1e-9, "bob peaks a quarter period in");
}
