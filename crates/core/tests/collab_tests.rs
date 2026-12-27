//! Markers with attachments, locks, comments and versions.

use std::collections::BTreeMap;
use std::sync::Arc;

use kompy_core::*;

fn catalog() -> Arc<Catalog> {
    let port = |name: &str| PortSpec { name: name.into(), label: name.into(), doc: String::new(), ty: Default::default(), variadic: false };
    let spec = |kind: &str, label: &str, inputs: Vec<PortSpec>, params: Vec<ParamSpec>| NodeKindSpec {
        kind: kind.into(),
        label: label.into(),
        category: "Test".into(),
        doc: String::new(),
        output: Default::default(),
        inputs,
        params,
    };
    Arc::new(Catalog::new([
        spec("solid", "Solid", vec![], vec![]),
        spec(
            "blur",
            "Blur",
            vec![port("source")],
            vec![ParamSpec {
                name: "radius".into(),
                label: "radius".into(),
                ty: ParamType::Float { min: Some(0.0), max: Some(500.0) },
                default: Value::Number(5.0),
                doc: String::new(),
            }],
        ),
    ]))
}

fn add(s: &mut Session, kind: &str, id: &str) {
    s.apply(
        Command::AddNode { kind: kind.into(), id: Some(id.into()), name: None, position: None, params: BTreeMap::new(), inputs: BTreeMap::new() },
        Actor::User,
    )
    .unwrap();
}

fn key(node: &str, frame: i64, v: f64) -> Command {
    Command::SetKeyframe { node: node.into(), param: "radius".into(), frame, value: Value::Number(v), interp: None, ease: None }
}

fn frames(s: &Session) -> Vec<i64> {
    s.project().nodes["b"].params["radius"].keys().iter().map(|k| k.frame).collect()
}

#[test]
fn keys_attached_to_markers_move_with_them() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    s.apply(key("b", 10, 1.0), Actor::User).unwrap();
    s.apply(key("b", 40, 2.0), Actor::User).unwrap();
    s.apply(Command::SetMarker { name: "hit".into(), frame: 20, note: None }, Actor::User).unwrap();
    s.apply(Command::AttachKeyframe { node: "b".into(), param: "radius".into(), frame: 10, marker: Some("hit".into()) }, Actor::User).unwrap();
    assert_eq!(frames(&s), vec![20, 40], "attaching moves the key onto the marker");
    s.apply(Command::SetMarker { name: "hit".into(), frame: 30, note: None }, Actor::User).unwrap();
    assert_eq!(frames(&s), vec![30, 40], "moving the marker moves the key");
    s.undo(Actor::User);
    assert_eq!(frames(&s), vec![20, 40], "one undo step reverts marker and key");
    assert_eq!(s.project().marker_frame("hit"), Some(20));
    let e = s.apply(Command::SetMarker { name: "hit".into(), frame: 40, note: None }, Actor::User).unwrap_err();
    assert!(e.0.contains("two keyframes"), "{e}");
    s.apply(Command::RenameMarker { name: "hit".into(), to: "doc_lands".into() }, Actor::User).unwrap();
    assert_eq!(s.project().nodes["b"].params["radius"].keys()[0].marker.as_deref(), Some("doc_lands"));
    s.apply(Command::DeleteMarker { name: "doc_lands".into() }, Actor::User).unwrap();
    let k = &s.project().nodes["b"].params["radius"].keys()[0];
    assert_eq!((k.frame, k.marker.clone()), (20, None), "deleting detaches but keeps the frame");
}

#[test]
fn locked_nodes_refuse_changes_and_agents_cannot_unlock() {
    let mut s = Session::new(catalog());
    add(&mut s, "solid", "a");
    add(&mut s, "blur", "b");
    s.apply(Command::SetLock { node: "b".into(), locked: true }, Actor::User).unwrap();
    let agent = Actor::Agent("bot".into());
    for cmd in [
        Command::SetParam { node: "b".into(), param: "radius".into(), value: Param::Static(Value::Number(2.0)) },
        Command::DeleteNode { node: "b".into() },
        Command::MoveNode { node: "b".into(), position: [1.0, 1.0] },
        Command::Connect { from: "a".into(), to: "b".into(), port: "source".into() },
        key("b", 5, 1.0),
    ] {
        let e = s.apply(cmd, agent.clone()).unwrap_err();
        assert!(e.0.contains("locked by the person"), "{e}");
    }
    let e = s.apply(Command::SetLock { node: "b".into(), locked: false }, agent).unwrap_err();
    assert!(e.0.contains("only the person can unlock"), "{e}");
    s.apply(Command::SetLock { node: "b".into(), locked: false }, Actor::User).unwrap();
    s.apply(Command::MoveNode { node: "b".into(), position: [1.0, 1.0] }, Actor::User).unwrap();
}

#[test]
fn comments_are_attributed_and_resolvable() {
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    s.apply(
        Command::AddComment { id: Some("c1".into()), frame: 43, node: Some("b".into()), text: "feels off".into(), author: "spoofed".into() },
        Actor::User,
    )
    .unwrap();
    s.apply(Command::ReplyComment { id: "c1".into(), text: "softened it".into(), author: String::new() }, Actor::Agent("bot".into())).unwrap();
    s.apply(Command::ResolveComment { id: "c1".into(), resolved: true }, Actor::Agent("bot".into())).unwrap();
    let c = &s.project().comments[0];
    assert_eq!(c.author, "user", "author comes from the actor, not the payload");
    assert_eq!(c.replies[0].author, "bot");
    assert!(c.resolved);
    let e = s.apply(Command::ResolveComment { id: "zz".into(), resolved: true }, Actor::User).unwrap_err();
    assert!(e.0.contains("comments: c1"), "{e}");
    s.undo(Actor::User);
    assert!(!s.project().comments[0].resolved);
}

#[test]
fn versions_save_list_diff_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::new(catalog());
    add(&mut s, "blur", "b");
    versions::save(dir.path(), "music-a", "first score", s.project()).unwrap();
    add(&mut s, "solid", "a");
    s.apply(Command::SetParam { node: "b".into(), param: "radius".into(), value: Param::Static(Value::Number(9.0)) }, Actor::User).unwrap();
    let list = versions::list(dir.path()).unwrap();
    assert_eq!(list[0].name, "music-a");
    let v = versions::load(dir.path(), "music-a").unwrap();
    let d = versions::diff(s.project(), &v.project);
    assert_eq!(d.removed, vec!["a (Solid)".to_string()]);
    assert_eq!(d.changed, vec!["b (Blur)".to_string()]);
    s.apply(Command::ReplaceProject { label: "Restore music-a".into(), project: Box::new(v.project.clone()) }, Actor::User).unwrap();
    assert_eq!(s.project().nodes.len(), 1);
    s.undo(Actor::User);
    assert_eq!(s.project().nodes.len(), 2, "restoring is undoable");
    assert!(versions::load(dir.path(), "nope").unwrap_err().to_string().contains("versions: music-a"));
    assert!(versions::save(dir.path(), "bad name", "", s.project()).is_err());
}
