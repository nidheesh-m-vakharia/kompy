//! Typed edit commands. Every change to a project, from the UI or an agent,
//! is one of these applied through `Session::apply`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::anim::{Interp, Keyframe, Param, default_ease};
use crate::model::{Link, Node, NodeId, Project, Settings, TimeRange, new_id};
use crate::spec::{Catalog, ParamType};
use crate::value::Value;

/// Every `op` name a serialized command can have (tested against the enum).
pub const COMMAND_OPS: &[&str] = &[
    "add_node", "delete_node", "connect", "disconnect", "set_param", "set_expression", "clear_expression", "set_keyframe",
    "delete_keyframe", "move_keyframes", "move_node", "rename_node", "set_time_range", "set_bypass", "set_settings", "set_marker",
    "delete_marker", "add_layout", "remove_layout", "rename_layout", "set_active_layout", "set_override", "clear_override",
    "add_audio", "set_audio", "move_audio", "remove_audio", "rename_marker", "set_style", "attach_keyframe", "set_lock",
    "add_comment", "reply_comment", "resolve_comment", "delete_comment", "replace_project", "batch",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    /// Adds a node. Unspecified params get the kind's defaults. `inputs` maps
    /// port name to an upstream node id or name.
    AddNode {
        kind: String,
        #[serde(default)]
        id: Option<NodeId>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        position: Option<[f32; 2]>,
        #[serde(default)]
        params: BTreeMap<String, Param>,
        #[serde(default)]
        inputs: BTreeMap<String, String>,
    },
    DeleteNode { node: String },
    /// Connects `from`'s output into `to`'s input `port`, replacing any link.
    Connect { from: String, to: String, port: String },
    Disconnect { node: String, port: String },
    /// Replaces a parameter: a static value, or `{"keys": [...]}`.
    SetParam { node: String, param: String, value: Param },
    /// Drives a param with a script (JavaScript): `expr` runs every frame
    /// and reads the current static or keyframed value as `value`.
    SetExpression { node: String, param: String, expr: String },
    /// Removes a param's expression, keeping its static or keyframed value.
    ClearExpression { node: String, param: String },
    /// Adds or replaces the keyframe at `frame`. A static param becomes animated.
    SetKeyframe {
        node: String,
        param: String,
        frame: i64,
        value: Value,
        #[serde(default)]
        interp: Option<Interp>,
        #[serde(default)]
        ease: Option<[f64; 4]>,
    },
    /// Removes the keyframe at `frame`. Removing the last one leaves its value static.
    DeleteKeyframe { node: String, param: String, frame: i64 },
    /// Shifts the keyframes at `frames` by `delta` frames, all or none.
    MoveKeyframes { node: String, param: String, frames: Vec<i64>, delta: i64 },
    MoveNode { node: String, position: [f32; 2] },
    RenameNode { node: String, name: String },
    SetTimeRange { node: String, time: Option<TimeRange> },
    SetBypass { node: String, bypass: bool },
    SetSettings { settings: Settings },
    /// Adds a named marker, or moves an existing one.
    SetMarker {
        name: String,
        frame: i64,
        #[serde(default)]
        note: Option<String>,
    },
    DeleteMarker { name: String },
    /// Adds an output format, e.g. {"name": "vertical", "width": 1080, "height": 1920}.
    AddLayout { name: String, width: u32, height: u32 },
    RemoveLayout { name: String },
    RenameLayout { name: String, to: String },
    /// Makes a layout the one being edited and viewed (`null` or "base" for the base format).
    SetActiveLayout { name: Option<String> },
    /// Sets a param's value in one layout only.
    SetOverride { node: String, layout: String, param: String, value: Param },
    /// Removes a layout override, so the param follows the base value again.
    ClearOverride { node: String, layout: String, param: String },
    /// Adds an audio clip (id and name are generated when empty).
    AddAudio { clip: crate::audio::AudioClip },
    /// Changes fields of an audio clip (by id or name).
    SetAudio { clip: String, patch: crate::audio::AudioPatch },
    /// Moves a clip: to `start` frames after `marker`, or to absolute frame
    /// `start` when no marker is given (detaching it from any marker).
    MoveAudio {
        clip: String,
        start: i64,
        #[serde(default)]
        marker: Option<String>,
    },
    RemoveAudio { clip: String },
    RenameMarker { name: String, to: String },
    /// Replaces the project's style-lock rules (checked by `check`).
    SetStyle { style: crate::model::StyleRules },
    // ---- collaboration: marker attachments, locks, comments, versions ----
    /// Attaches the keyframe at `frame` to `marker` (moving it onto the
    /// marker's frame), or detaches it when `marker` is null.
    AttachKeyframe {
        node: String,
        param: String,
        frame: i64,
        #[serde(default)]
        marker: Option<String>,
    },
    /// Locks or unlocks a node. Only the person may unlock.
    SetLock { node: String, locked: bool },
    /// Pins a comment to a frame (and optionally a node). `author` is
    /// filled in by the session from who applies the command.
    AddComment {
        #[serde(default)]
        id: Option<String>,
        frame: i64,
        #[serde(default)]
        node: Option<String>,
        text: String,
        #[serde(default)]
        author: String,
    },
    ReplyComment {
        id: String,
        text: String,
        #[serde(default)]
        author: String,
    },
    ResolveComment {
        id: String,
        #[serde(default = "yes")]
        resolved: bool,
    },
    DeleteComment { id: String },
    /// Replaces the whole project (restoring a saved version) as one edit.
    ReplaceProject { label: String, project: Box<Project> },
    /// Applies every command or none, as one undo step.
    Batch { commands: Vec<Command> },
}

impl Command {
    pub fn label(&self) -> String {
        match self {
            Command::AddNode { kind, .. } => format!("Add {kind}"),
            Command::DeleteNode { .. } => "Delete node".into(),
            Command::Connect { port, .. } => format!("Connect {port}"),
            Command::Disconnect { port, .. } => format!("Disconnect {port}"),
            Command::SetParam { param, .. } => format!("Set {param}"),
            Command::SetExpression { param, .. } => format!("Expression on {param}"),
            Command::ClearExpression { param, .. } => format!("Clear expression on {param}"),
            Command::SetKeyframe { param, frame, .. } => format!("Keyframe {param} @{frame}"),
            Command::DeleteKeyframe { param, frame, .. } => format!("Delete key {param} @{frame}"),
            Command::MoveKeyframes { param, frames, .. } => match frames.len() {
                1 => format!("Move key {param}"),
                n => format!("Move {n} keys {param}"),
            },
            Command::MoveNode { .. } => "Move node".into(),
            Command::RenameNode { name, .. } => format!("Rename to {name}"),
            Command::SetTimeRange { .. } => "Set time range".into(),
            Command::SetBypass { bypass, .. } => if *bypass { "Bypass" } else { "Enable" }.into(),
            Command::SetSettings { .. } => "Project settings".into(),
            Command::SetMarker { name, frame, .. } => format!("Marker {name} @{frame}"),
            Command::DeleteMarker { name } => format!("Delete marker {name}"),
            Command::AddLayout { name, .. } => format!("Add layout {name}"),
            Command::RemoveLayout { name } => format!("Remove layout {name}"),
            Command::RenameLayout { name, to } => format!("Rename layout {name} to {to}"),
            Command::SetActiveLayout { name } => format!("Layout {}", name.as_deref().unwrap_or("base")),
            Command::SetOverride { param, layout, .. } => format!("Set {param} in {layout}"),
            Command::ClearOverride { param, layout, .. } => format!("Reset {param} in {layout}"),
            Command::AddAudio { clip } => format!("Add audio {}", if clip.name.is_empty() { &clip.file } else { &clip.name }),
            Command::SetAudio { clip, .. } => format!("Edit audio {clip}"),
            Command::MoveAudio { clip, .. } => format!("Move audio {clip}"),
            Command::RemoveAudio { clip } => format!("Remove audio {clip}"),
            Command::RenameMarker { name, to } => format!("Rename marker {name} to {to}"),
            Command::SetStyle { .. } => "Style rules".into(),
            Command::AttachKeyframe { param, marker: Some(m), .. } => format!("Attach {param} key to {m}"),
            Command::AttachKeyframe { param, marker: None, .. } => format!("Detach {param} key"),
            Command::SetLock { locked, .. } => if *locked { "Lock" } else { "Unlock" }.into(),
            Command::AddComment { .. } => "Comment".into(),
            Command::ReplyComment { .. } => "Reply".into(),
            Command::ResolveComment { resolved, .. } => if *resolved { "Resolve comment" } else { "Reopen comment" }.into(),
            Command::DeleteComment { .. } => "Delete comment".into(),
            Command::ReplaceProject { label, .. } => label.clone(),
            Command::Batch { commands } => match commands.as_slice() {
                [one] => one.label(),
                _ => format!("{} edits", commands.len()),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct CommandError(pub String);

fn err<T>(msg: impl Into<String>) -> Result<T, CommandError> {
    Err(CommandError(msg.into()))
}

/// Result of applying a command: ids of nodes it created, in order.
#[derive(Debug, Default, Clone)]
pub struct Applied {
    pub created: Vec<NodeId>,
}

/// Applies `cmd` to `project` in place. On error the project may be partly
/// modified; `Session` applies to a copy and discards it on failure.
pub fn apply(project: &mut Project, catalog: &Catalog, cmd: &Command, out: &mut Applied) -> Result<(), CommandError> {
    match cmd {
        Command::AddNode { kind, id, name, position, params, inputs } => {
            let Some(spec) = catalog.get(kind) else {
                return err(format!("unknown node kind {kind:?}; valid kinds: {}", catalog.kind_names()));
            };
            let id = match id {
                Some(id) if project.nodes.contains_key(id) => return err(format!("node id {id:?} already exists")),
                Some(id) if !valid_id(id) => {
                    return err(format!("node id {id:?} is invalid; use letters, digits, '_' or '-' (max 64)"));
                }
                Some(id) => id.clone(),
                None => new_id("n"),
            };
            let name = name.clone().unwrap_or_else(|| unique_name(project, &spec.label));
            let mut node = Node {
                id: id.clone(),
                kind: kind.clone(),
                name,
                position: position.unwrap_or_else(|| next_position(project)),
                params: spec.params.iter().map(|p| (p.name.clone(), Param::Static(p.default.clone()))).collect(),
                inputs: BTreeMap::new(),
                time: None,
                bypass: false,
                overrides: BTreeMap::new(),
                locked: false,
            };
            for (pname, value) in params {
                let mut value = value.clone();
                if let Param::Animated { keys } = value.base_mut() {
                    prepare_keys(keys);
                }
                hex_colors(catalog, &node, pname, &mut value);
                check_param(catalog, &node, pname, &value)?;
                node.params.insert(pname.clone(), value);
            }
            project.nodes.insert(id.clone(), node);
            for (port, from) in inputs {
                connect(project, catalog, from, &id, port)?;
            }
            out.created.push(id);
        }
        Command::DeleteNode { node } => {
            let id = resolve(project, node)?;
            project.nodes.remove(&id);
            for n in project.nodes.values_mut() {
                n.inputs.retain(|_, l| l.node != id);
            }
        }
        Command::Connect { from, to, port } => connect(project, catalog, from, to, port)?,
        Command::Disconnect { node, port } => {
            let id = resolve(project, node)?;
            let n = project.nodes.get_mut(&id).unwrap();
            if n.inputs.remove(port).is_none() {
                let connected: Vec<_> = n.inputs.keys().cloned().collect();
                return err(format!(
                    "input {port:?} on {id} is not connected; connected inputs: {}",
                    if connected.is_empty() { "(none)".into() } else { connected.join(", ") }
                ));
            }
        }
        Command::SetParam { node, param, value } => {
            let id = resolve(project, node)?;
            let mut value = value.clone();
            if let Param::Animated { keys } = value.base_mut() {
                prepare_keys(keys);
            }
            hex_colors(catalog, &project.nodes[&id], param, &mut value);
            check_param(catalog, &project.nodes[&id], param, &value)?;
            let layout = project.active().map(String::from);
            project.nodes.get_mut(&id).unwrap().set_effective(layout.as_deref(), param, value);
        }
        Command::SetExpression { node, param, expr } => {
            let id = resolve(project, node)?;
            let layout = project.active().map(String::from);
            let n = &project.nodes[&id];
            let Some(existing) = n.effective(layout.as_deref(), param) else {
                let spec = catalog.get(&n.kind).expect("node kinds are validated on add");
                return err(format!("unknown param {param:?} on {id} ({}); valid params: {}", n.kind, spec.param_names()));
            };
            let p = Param::Expression { expr: expr.clone(), base: Box::new(existing.base().clone()) };
            check_param(catalog, n, param, &p)?;
            project.nodes.get_mut(&id).unwrap().set_effective(layout.as_deref(), param, p);
        }
        Command::ClearExpression { node, param } => {
            let id = resolve(project, node)?;
            let layout = project.active().map(String::from);
            let n = &project.nodes[&id];
            let Some(existing) = n.effective(layout.as_deref(), param) else {
                let spec = catalog.get(&n.kind).expect("node kinds are validated on add");
                return err(format!("unknown param {param:?} on {id} ({}); valid params: {}", n.kind, spec.param_names()));
            };
            if existing.expression().is_none() {
                return err(format!("param {param:?} on {id} has no expression"));
            }
            let base = existing.base().clone();
            project.nodes.get_mut(&id).unwrap().set_effective(layout.as_deref(), param, base);
        }
        Command::SetKeyframe { node, param, frame, value, interp, ease } => {
            let id = resolve(project, node)?;
            let layout = project.active().map(String::from);
            let n = &project.nodes[&id];
            let existing = n.effective(layout.as_deref(), param).cloned();
            let value = &{
                let mut p = Param::Static(value.clone());
                hex_colors(catalog, n, param, &mut p);
                p.value_at(0.0)
            };
            let mut keys = match existing.as_ref().map(Param::base) {
                Some(Param::Animated { keys }) => keys.clone(),
                _ => Vec::new(),
            };
            match keys.iter_mut().find(|k| k.frame == *frame) {
                Some(k) => {
                    k.value = value.clone();
                    if let Some(i) = interp {
                        k.interp = *i;
                    }
                    if let Some(e) = ease {
                        k.ease = *e;
                    }
                }
                None => keys.push(Keyframe {
                    id: new_id("k"),
                    frame: *frame,
                    value: value.clone(),
                    interp: interp.unwrap_or_default(),
                    ease: ease.unwrap_or_else(default_ease),
                    marker: None,
                }),
            }
            keys.sort_by_key(|k| k.frame);
            // Keeps an expression over the keys, if there is one.
            let p = match &existing {
                Some(e) => e.with_base(Param::Animated { keys }),
                None => Param::Animated { keys },
            };
            check_param(catalog, n, param, &p)?;
            project.nodes.get_mut(&id).unwrap().set_effective(layout.as_deref(), param, p);
        }
        Command::DeleteKeyframe { node, param, frame } => {
            let id = resolve(project, node)?;
            let layout = project.active().map(String::from);
            let n = project.nodes.get_mut(&id).unwrap();
            let Some(p) = n.effective_mut(layout.as_deref(), param) else {
                return err(format!("param {param:?} on {id} has no keyframes"));
            };
            let Param::Animated { keys } = p.base_mut() else {
                return err(format!("param {param:?} on {id} has no keyframes"));
            };
            let Some(i) = keys.iter().position(|k| k.frame == *frame) else {
                let frames: Vec<String> = keys.iter().map(|k| k.frame.to_string()).collect();
                return err(format!("no keyframe at frame {frame} on {id}.{param}; keyframes are at {}", frames.join(", ")));
            };
            let removed = keys.remove(i);
            if keys.is_empty() {
                // The last key's value stays, as a static base (an
                // expression over it is kept).
                *p.base_mut() = Param::Static(removed.value);
            }
        }
        Command::MoveKeyframes { node, param, frames, delta } => {
            let id = resolve(project, node)?;
            let layout = project.active().map(String::from);
            let n = project.nodes.get_mut(&id).unwrap();
            let Some(Param::Animated { keys }) = n.effective_mut(layout.as_deref(), param).map(Param::base_mut) else {
                return err(format!("param {param:?} on {id} has no keyframes"));
            };
            let all: Vec<String> = keys.iter().map(|k| k.frame.to_string()).collect();
            for f in frames {
                if !keys.iter().any(|k| k.frame == *f) {
                    return err(format!("no keyframe at frame {f} on {id}.{param}; keyframes are at {}", all.join(", ")));
                }
            }
            for k in keys.iter_mut() {
                if frames.contains(&k.frame) {
                    k.frame += delta;
                }
            }
            keys.sort_by_key(|k| k.frame);
            if let Some(w) = keys.windows(2).find(|w| w[0].frame == w[1].frame) {
                return err(format!(
                    "moving keys by {delta} would put two keyframes on frame {} of {id}.{param}; move them past it or delete one",
                    w[0].frame
                ));
            }
        }
        Command::MoveNode { node, position } => {
            let id = resolve(project, node)?;
            project.nodes.get_mut(&id).unwrap().position = *position;
        }
        Command::RenameNode { node, name } => {
            let id = resolve(project, node)?;
            if name.trim().is_empty() {
                return err("node name must not be empty");
            }
            if project.nodes.values().any(|n| n.name == *name && n.id != id) {
                return err(format!("another node is already named {name:?}"));
            }
            project.nodes.get_mut(&id).unwrap().name = name.clone();
        }
        Command::SetTimeRange { node, time } => {
            let id = resolve(project, node)?;
            if let Some(t) = time
                && t.end <= t.start
            {
                return err(format!("time range end ({}) must be after start ({})", t.end, t.start));
            }
            project.nodes.get_mut(&id).unwrap().time = *time;
        }
        Command::SetBypass { node, bypass } => {
            let id = resolve(project, node)?;
            project.nodes.get_mut(&id).unwrap().bypass = *bypass;
        }
        Command::SetSettings { settings } => {
            if settings.width == 0 || settings.height == 0 || settings.width > 16384 || settings.height > 16384 {
                return err(format!(
                    "project size {}x{} is invalid; width and height must be 1..=16384",
                    settings.width, settings.height
                ));
            }
            if !settings.frame_rate.is_valid() {
                return err(format!(
                    "frame rate {} is invalid; use a positive rational such as {{\"num\": 24000, \"den\": 1001}}",
                    settings.frame_rate
                ));
            }
            if settings.duration == 0 {
                return err("duration must be at least 1 frame");
            }
            project.settings = settings.clone();
        }
        Command::SetMarker { name, frame, note } => {
            if !valid_id(name) {
                return err(format!("marker name {name:?} is invalid; use letters, digits, '_' or '-' (max 64), e.g. \"doc_lands\""));
            }
            let m = project.markers.entry(name.clone()).or_insert(crate::model::Marker { frame: *frame, note: String::new() });
            if let Some(n) = note {
                m.note = n.clone();
            }
            // Moving a marker moves everything attached to it.
            project.retime_marker(name, *frame).map_err(CommandError)?;
        }
        Command::SetStyle { style } => {
            if !(0.0..=2.0).contains(&style.palette_tolerance) {
                return err(format!("palette_tolerance {} is invalid; use a distance in [0, 2]", style.palette_tolerance));
            }
            project.style = style.clone();
        }
        Command::DeleteMarker { name } => {
            let Some(removed) = project.markers.remove(name) else {
                return err(format!("no marker named {name:?}; markers: {}", marker_names(project)));
            };
            // Clips attached to the marker keep their place in time.
            for c in project.audio.iter_mut().filter(|c| c.marker.as_deref() == Some(name.as_str())) {
                c.start += removed.frame;
                c.marker = None;
            }
            // Attached keys keep their frames.
            for_each_key(project, |k| {
                if k.marker.as_deref() == Some(name.as_str()) {
                    k.marker = None;
                }
            });
        }
        Command::RenameMarker { name, to } => {
            if !valid_id(to) {
                return err(format!("marker name {to:?} is invalid; use letters, digits, '_' or '-' (max 64)"));
            }
            if project.markers.contains_key(to) {
                return err(format!("a marker named {to:?} already exists"));
            }
            let Some(m) = project.markers.remove(name) else {
                return err(format!("no marker named {name:?}; markers: {}", marker_names(project)));
            };
            project.markers.insert(to.clone(), m);
            for_each_key(project, |k| {
                if k.marker.as_deref() == Some(name.as_str()) {
                    k.marker = Some(to.clone());
                }
            });
            for c in project.audio.iter_mut().filter(|c| c.marker.as_deref() == Some(name.as_str())) {
                c.marker = Some(to.clone());
            }
        }
        Command::AttachKeyframe { node, param, frame, marker } => {
            let id = resolve(project, node)?;
            let target = match marker {
                Some(m) => Some(project.marker_frame(m).ok_or_else(|| {
                    CommandError(format!("no marker named {m:?}; markers: {}", marker_names(project)))
                })?),
                None => None,
            };
            let n = project.nodes.get_mut(&id).unwrap();
            let Some(Param::Animated { keys }) = n.params.get_mut(param).map(Param::base_mut) else {
                return err(format!("param {param:?} on {id} has no keyframes"));
            };
            let Some(k) = keys.iter_mut().find(|k| k.frame == *frame) else {
                let frames: Vec<String> = keys.iter().map(|k| k.frame.to_string()).collect();
                return err(format!("no keyframe at frame {frame} on {id}.{param}; keyframes are at {}", frames.join(", ")));
            };
            k.marker = marker.clone();
            if let Some(f) = target {
                k.frame = f;
            }
            keys.sort_by_key(|k| k.frame);
            if keys.windows(2).any(|w| w[0].frame == w[1].frame) {
                return err(format!("{id}.{param} already has a keyframe on the marker's frame; delete it or attach that one instead"));
            }
        }
        Command::SetLock { node, locked } => {
            let id = resolve(project, node)?;
            project.nodes.get_mut(&id).unwrap().locked = *locked;
        }
        Command::AddComment { id, frame, node, text, author } => {
            if text.trim().is_empty() {
                return err("comment text must not be empty");
            }
            let node = match node {
                Some(n) => Some(resolve(project, n)?),
                None => None,
            };
            let id = id.clone().unwrap_or_else(|| new_id("c"));
            if project.comments.iter().any(|c| c.id == id) {
                return err(format!("comment id {id:?} already exists"));
            }
            project.comments.push(crate::model::Comment {
                id,
                frame: *frame,
                node,
                author: author.clone(),
                text: text.clone(),
                resolved: false,
                replies: Vec::new(),
            });
        }
        Command::ReplyComment { id, text, author } => {
            let c = find_comment(project, id)?;
            c.replies.push(crate::model::Reply { author: author.clone(), text: text.clone() });
        }
        Command::ResolveComment { id, resolved } => {
            find_comment(project, id)?.resolved = *resolved;
        }
        Command::DeleteComment { id } => {
            let before = project.comments.len();
            project.comments.retain(|c| c.id != *id);
            if project.comments.len() == before {
                return err(format!("no comment with id {id:?}"));
            }
        }
        Command::ReplaceProject { project: next, .. } => {
            for node in next.nodes.values() {
                if catalog.get(&node.kind).is_none() {
                    return err(format!("node {} has unknown kind {:?}; this build knows: {}", node.id, node.kind, catalog.kind_names()));
                }
            }
            *project = (**next).clone();
        }
        Command::AddLayout { name, width, height } => {
            if !valid_id(name) || name == "base" {
                return err(format!("layout name {name:?} is invalid; use letters, digits, '_' or '-' (not \"base\"), e.g. \"vertical\""));
            }
            if project.layout(name).is_some() {
                return err(format!("a layout named {name:?} already exists; layouts: {}", project.layout_names()));
            }
            if *width == 0 || *height == 0 || *width > 16384 || *height > 16384 {
                return err(format!("layout size {width}x{height} is invalid; width and height must be 1..=16384"));
            }
            project.layouts.push(crate::model::Layout { name: name.clone(), width: *width, height: *height });
        }
        Command::RemoveLayout { name } => {
            let Some(i) = project.layouts.iter().position(|l| l.name == *name) else {
                return err(format!("no layout named {name:?}; layouts: {}", project.layout_names()));
            };
            project.layouts.remove(i);
            if project.active_layout.as_deref() == Some(name) {
                project.active_layout = None;
            }
            for n in project.nodes.values_mut() {
                n.overrides.remove(name);
            }
        }
        Command::RenameLayout { name, to } => {
            if !valid_id(to) || to == "base" {
                return err(format!("layout name {to:?} is invalid; use letters, digits, '_' or '-' (not \"base\")"));
            }
            if project.layout(to).is_some() {
                return err(format!("a layout named {to:?} already exists"));
            }
            let Some(l) = project.layouts.iter_mut().find(|l| l.name == *name) else {
                return err(format!("no layout named {name:?}; layouts: {}", project.layout_names()));
            };
            l.name = to.clone();
            if project.active_layout.as_deref() == Some(name) {
                project.active_layout = Some(to.clone());
            }
            for n in project.nodes.values_mut() {
                if let Some(o) = n.overrides.remove(name) {
                    n.overrides.insert(to.clone(), o);
                }
            }
        }
        Command::SetActiveLayout { name } => match name.as_deref() {
            None | Some("base") => project.active_layout = None,
            Some(n) => {
                if project.layout(n).is_none() {
                    return err(format!("no layout named {n:?}; layouts: {}", project.layout_names()));
                }
                project.active_layout = Some(n.to_string());
            }
        },
        Command::SetOverride { node, layout, param, value } => {
            let id = resolve(project, node)?;
            if project.layout(layout).is_none() {
                return err(format!("no layout named {layout:?}; layouts: {}", project.layout_names()));
            }
            let mut value = value.clone();
            if let Param::Animated { keys } = value.base_mut() {
                prepare_keys(keys);
            }
            hex_colors(catalog, &project.nodes[&id], param, &mut value);
            check_param(catalog, &project.nodes[&id], param, &value)?;
            project.nodes.get_mut(&id).unwrap().set_effective(Some(layout), param, value);
        }
        Command::ClearOverride { node, layout, param } => {
            let id = resolve(project, node)?;
            let n = project.nodes.get_mut(&id).unwrap();
            let removed = n.overrides.get_mut(layout).and_then(|o| o.remove(param));
            if removed.is_none() {
                return err(format!("{id}.{param} has no override in layout {layout:?}"));
            }
            if n.overrides.get(layout).is_some_and(|o| o.is_empty()) {
                n.overrides.remove(layout);
            }
        }
        Command::AddAudio { clip } => {
            let mut clip = clip.clone();
            if clip.id.is_empty() {
                clip.id = new_id("a");
            } else if !valid_id(&clip.id) {
                return err(format!("audio clip id {:?} is invalid; use letters, digits, '_' or '-' (max 64)", clip.id));
            } else if project.audio.iter().any(|c| c.id == clip.id) {
                return err(format!("audio clip id {:?} already exists", clip.id));
            }
            if clip.name.is_empty() {
                let stem = std::path::Path::new(&clip.file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                clip.name = unique_audio_name(project, if stem.is_empty() { "Audio" } else { &stem });
            } else if project.audio.iter().any(|c| c.name == clip.name) {
                return err(format!("another audio clip is already named {:?}", clip.name));
            }
            clip.validate(project).map_err(CommandError)?;
            project.audio.push(clip);
        }
        Command::SetAudio { clip, patch } => {
            let i = resolve_audio(project, clip)?;
            let mut c = project.audio[i].clone();
            patch.apply(&mut c);
            if let Some(n) = &patch.name
                && project.audio.iter().enumerate().any(|(j, o)| j != i && o.name == *n)
            {
                return err(format!("another audio clip is already named {n:?}"));
            }
            c.validate(project).map_err(CommandError)?;
            project.audio[i] = c;
        }
        Command::MoveAudio { clip, start, marker } => {
            let i = resolve_audio(project, clip)?;
            let mut c = project.audio[i].clone();
            c.start = *start;
            c.marker = marker.clone();
            c.validate(project).map_err(CommandError)?;
            project.audio[i] = c;
        }
        Command::RemoveAudio { clip } => {
            let i = resolve_audio(project, clip)?;
            project.audio.remove(i);
        }
        Command::Batch { commands } => {
            for (i, c) in commands.iter().enumerate() {
                apply(project, catalog, c, out)
                    .map_err(|e| CommandError(format!("batch command {i} ({}): {}", c.label(), e.0)))?;
            }
        }
    }
    Ok(())
}

fn yes() -> bool {
    true
}

fn for_each_key(project: &mut Project, mut f: impl FnMut(&mut Keyframe)) {
    for n in project.nodes.values_mut() {
        for p in n.params.values_mut() {
            if let Param::Animated { keys } = p.base_mut() {
                keys.iter_mut().for_each(&mut f);
            }
        }
    }
}

fn find_comment<'a>(project: &'a mut Project, id: &str) -> Result<&'a mut crate::model::Comment, CommandError> {
    let ids: Vec<String> = project.comments.iter().map(|c| c.id.clone()).collect();
    project.comments.iter_mut().find(|c| c.id == id).ok_or_else(|| {
        CommandError(format!("no comment with id {id:?}; comments: {}", if ids.is_empty() { "(none)".into() } else { ids.join(", ") }))
    })
}

fn resolve_audio(project: &Project, id_or_name: &str) -> Result<usize, CommandError> {
    project.find_audio(id_or_name).ok_or_else(|| {
        let names: Vec<String> = project.audio.iter().map(|c| format!("{} ({})", c.id, c.name)).collect();
        CommandError(format!(
            "no audio clip with id or name {id_or_name:?}; clips: {}",
            if names.is_empty() { "(none)".into() } else { names.join(", ") }
        ))
    })
}

fn unique_audio_name(project: &Project, base: &str) -> String {
    let taken = |n: &str| project.audio.iter().any(|c| c.name == n);
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
}

/// A node's kind spec. A kind can disappear after it was added (an effect
/// file removed or failing to load), so this is an error, not a panic.
fn kind_spec<'a>(catalog: &'a Catalog, id: &str, kind: &str) -> Result<&'a crate::spec::NodeKindSpec, CommandError> {
    catalog.get(kind).ok_or_else(|| {
        CommandError(format!(
            "node {id} uses the kind {kind:?}, which is not available (an effect file removed or failing to load?); restore it or delete the node"
        ))
    })
}

fn marker_names(project: &Project) -> String {
    if project.markers.is_empty() {
        "(none)".into()
    } else {
        project.markers.keys().cloned().collect::<Vec<_>>().join(", ")
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn resolve(project: &Project, id_or_name: &str) -> Result<NodeId, CommandError> {
    match project.find(id_or_name) {
        Some(n) => Ok(n.id.clone()),
        None => {
            let mut names: Vec<String> = project.nodes.values().map(|n| format!("{} ({})", n.id, n.name)).collect();
            names.truncate(20);
            err(format!(
                "no node with id or name {id_or_name:?}; nodes: {}",
                if names.is_empty() { "(project is empty)".into() } else { names.join(", ") }
            ))
        }
    }
}

fn connect(project: &mut Project, catalog: &Catalog, from: &str, to: &str, port: &str) -> Result<(), CommandError> {
    let from_id = resolve(project, from)?;
    let to_id = resolve(project, to)?;
    let to_node = &project.nodes[&to_id];
    let spec = kind_spec(catalog, &to_id, &to_node.kind)?;
    let Some(port_spec) = spec.input(port) else {
        return err(format!("unknown input {port:?}; {} has inputs: {}", to_node.kind, spec.input_names()));
    };
    let port = &spec.concrete_port(port, &to_node.inputs);
    let from_node = &project.nodes[&from_id];
    let from_out = catalog.get(&from_node.kind).map(|s| s.output).unwrap_or_default();
    if from_out != port_spec.ty {
        return err(format!(
            "input {port:?} on {} ({}) takes {}, but {} ({}) outputs {}",
            to_id,
            to_node.kind,
            port_spec.ty.describe(),
            from_id,
            from_node.kind,
            from_out.describe()
        ));
    }
    if project.is_upstream(&to_id, &from_id) {
        return err(format!("connecting {from_id} into {to_id}.{port} would create a cycle"));
    }
    project.nodes.get_mut(&to_id).unwrap().inputs.insert(port.to_string(), Link::to(from_id));
    Ok(())
}

fn prepare_keys(keys: &mut [Keyframe]) {
    for k in keys.iter_mut() {
        if k.id.is_empty() {
            k.id = new_id("k");
        }
    }
    keys.sort_by_key(|k| k.frame);
}

/// Color params also take an sRGB hex string ("#rrggbb" or "#rrggbbaa"),
/// stored as the ACEScg value it stands for.
fn hex_colors(catalog: &Catalog, node: &Node, name: &str, value: &mut Param) {
    let is_color = catalog.get(&node.kind).and_then(|s| s.param(name)).is_some_and(|p| matches!(p.ty, ParamType::Color));
    if !is_color {
        return;
    }
    let fix = |v: &mut Value| {
        if let Some(c) = v.as_str().and_then(crate::color::hex_to_working) {
            *v = Value::Vec4(c);
        }
    };
    match value.base_mut() {
        Param::Static(v) => fix(v),
        Param::Animated { keys } => keys.iter_mut().for_each(|k| fix(&mut k.value)),
        Param::Expression { .. } => {}
    }
}

fn check_param(catalog: &Catalog, node: &Node, name: &str, value: &Param) -> Result<(), CommandError> {
    let spec = kind_spec(catalog, &node.id, &node.kind)?;
    let Some(ps) = spec.param(name) else {
        return err(format!("unknown param {name:?} on {} ({}); valid params: {}", node.id, node.kind, spec.param_names()));
    };
    let where_ = format!("param {name:?} on {} ({})", node.id, node.kind);
    match value {
        Param::Expression { expr, base } => {
            if !ps.ty.animatable() || matches!(ps.ty, ParamType::Path) {
                return err(format!("{where_} cannot have an expression; only number, color and point params can"));
            }
            if expr.trim().is_empty() {
                return err(format!(
                    "{where_}: the expression is empty; clear it instead, or write one such as `value + Math.sin(time * 2) * 20`"
                ));
            }
            if expr.len() > 16_000 {
                return err(format!("{where_}: the expression is {} characters; the limit is 16000", expr.len()));
            }
            if base.expression().is_some() {
                return err(format!("{where_}: an expression's base cannot itself be an expression"));
            }
            check_param(catalog, node, name, base)
        }
        Param::Static(v) => ps.ty.check(v).map_err(|e| CommandError(format!("{where_} {e}"))),
        Param::Animated { keys } => {
            if !ps.ty.animatable() {
                return err(format!("{where_} cannot be animated; only number, color, point and path params can"));
            }
            if keys.is_empty() {
                return err(format!("{where_}: keyframe list is empty; use a static value instead"));
            }
            if keys.windows(2).any(|w| w[0].frame == w[1].frame) {
                return err(format!("{where_}: two keyframes share a frame"));
            }
            for k in keys {
                ps.ty.check(&k.value).map_err(|e| CommandError(format!("{where_} keyframe at {} {e}", k.frame)))?;
                if k.ease.iter().any(|x| !x.is_finite()) || !(0.0..=1.0).contains(&k.ease[0]) || !(0.0..=1.0).contains(&k.ease[2]) {
                    return err(format!("{where_} keyframe at {}: ease x values must be in [0, 1]", k.frame));
                }
            }
            if let ParamType::Path = ps.ty {
                let n = keys[0].value.as_path().map(|p| p.points.len());
                if keys.iter().any(|k| k.value.as_path().map(|p| p.points.len()) != n) {
                    return err(format!("{where_}: every path keyframe needs the same number of points"));
                }
            }
            Ok(())
        }
    }
}

fn unique_name(project: &Project, base: &str) -> String {
    let taken = |n: &str| project.nodes.values().any(|x| x.name == n);
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap()
}

fn next_position(project: &Project) -> [f32; 2] {
    let max_x = project.nodes.values().map(|n| n.position[0]).fold(f32::NEG_INFINITY, f32::max);
    if max_x.is_finite() { [max_x + 220.0, 0.0] } else { [0.0, 0.0] }
}
