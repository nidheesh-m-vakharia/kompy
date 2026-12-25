//! Typed edit commands. Every change to a project, from the UI or an agent,
//! is one of these applied through `Session::apply`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::anim::{Interp, Keyframe, Param, default_ease};
use crate::model::{Link, Node, NodeId, Project, Settings, TimeRange, new_id};
use crate::spec::{Catalog, ParamType};
use crate::value::Value;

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
            Command::AddAudio { clip } => format!("Add audio {}", if clip.name.is_empty() { &clip.file } else { &clip.name }),
            Command::SetAudio { clip, .. } => format!("Edit audio {clip}"),
            Command::MoveAudio { clip, .. } => format!("Move audio {clip}"),
            Command::RemoveAudio { clip } => format!("Remove audio {clip}"),
            Command::RenameMarker { name, to } => format!("Rename marker {name} to {to}"),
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
            };
            for (pname, value) in params {
                check_param(catalog, &node, pname, value)?;
                node.params.insert(pname.clone(), value.clone());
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
            if let Param::Animated { keys } = &mut value {
                prepare_keys(keys);
            }
            check_param(catalog, &project.nodes[&id], param, &value)?;
            project.nodes.get_mut(&id).unwrap().params.insert(param.clone(), value);
        }
        Command::SetKeyframe { node, param, frame, value, interp, ease } => {
            let id = resolve(project, node)?;
            let n = &project.nodes[&id];
            let mut keys = match n.params.get(param) {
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
                }),
            }
            keys.sort_by_key(|k| k.frame);
            let p = Param::Animated { keys };
            check_param(catalog, n, param, &p)?;
            project.nodes.get_mut(&id).unwrap().params.insert(param.clone(), p);
        }
        Command::DeleteKeyframe { node, param, frame } => {
            let id = resolve(project, node)?;
            let n = project.nodes.get_mut(&id).unwrap();
            let Some(Param::Animated { keys }) = n.params.get_mut(param) else {
                return err(format!("param {param:?} on {id} has no keyframes"));
            };
            let Some(i) = keys.iter().position(|k| k.frame == *frame) else {
                let frames: Vec<String> = keys.iter().map(|k| k.frame.to_string()).collect();
                return err(format!("no keyframe at frame {frame} on {id}.{param}; keyframes are at {}", frames.join(", ")));
            };
            let removed = keys.remove(i);
            if keys.is_empty() {
                n.params.insert(param.clone(), Param::Static(removed.value));
            }
        }
        Command::MoveKeyframes { node, param, frames, delta } => {
            let id = resolve(project, node)?;
            let n = project.nodes.get_mut(&id).unwrap();
            let Some(Param::Animated { keys }) = n.params.get_mut(param) else {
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
            m.frame = *frame;
            if let Some(n) = note {
                m.note = n.clone();
            }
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
            for c in project.audio.iter_mut().filter(|c| c.marker.as_deref() == Some(name.as_str())) {
                c.marker = Some(to.clone());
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
    let spec = catalog.get(&to_node.kind).expect("node kinds are validated on add");
    let Some(port_spec) = spec.input(port) else {
        return err(format!("unknown input {port:?}; {} has inputs: {}", to_node.kind, spec.input_names()));
    };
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

fn check_param(catalog: &Catalog, node: &Node, name: &str, value: &Param) -> Result<(), CommandError> {
    let spec = catalog.get(&node.kind).expect("node kinds are validated on add");
    let Some(ps) = spec.param(name) else {
        return err(format!("unknown param {name:?} on {} ({}); valid params: {}", node.id, node.kind, spec.param_names()));
    };
    let where_ = format!("param {name:?} on {} ({})", node.id, node.kind);
    match value {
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
