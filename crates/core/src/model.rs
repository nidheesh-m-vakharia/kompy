use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::anim::Param;
use crate::value::{Rational, Value};

pub type NodeId = String;

/// Current project.json schema version. Bump it together with a migration in
/// `file::migrate`.
pub const SCHEMA_VERSION: u32 = 1;

/// Generates a new random id with a type prefix, e.g. `n_k3v9q2xa`.
pub fn new_id(prefix: &str) -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let suffix: String = (0..8).map(|_| ALPHABET[fastrand::usize(..ALPHABET.len())] as char).collect();
    format!("{prefix}_{suffix}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Precision {
    #[default]
    F16,
    F32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub width: u32,
    pub height: u32,
    pub frame_rate: Rational,
    /// Length in frames.
    pub duration: u32,
    #[serde(default)]
    pub precision: Precision,
    /// Musical time: the project's bars-and-beats grid.
    #[serde(default)]
    pub tempo: Tempo,
    /// Motion blur for renders and exports (samples 1 = off).
    #[serde(default)]
    pub motion_blur: MotionBlur,
}

/// Bars and beats over frames: `bpm` beats per minute, `beats_per_bar` per
/// bar, and bar 1 beat 1 at frame `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tempo {
    pub bpm: f64,
    pub beats_per_bar: u32,
    #[serde(default)]
    pub offset: i64,
}

impl Default for Tempo {
    fn default() -> Self {
        Self { bpm: 120.0, beats_per_bar: 4, offset: 0 }
    }
}

/// Motion blur: average `samples` sub-frame renders spread over `shutter`
/// of a frame (0.5 = a 180-degree shutter), centred on the frame.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MotionBlur {
    pub samples: u32,
    pub shutter: f64,
}

impl Default for MotionBlur {
    fn default() -> Self {
        Self { samples: 1, shutter: 0.5 }
    }
}

/// A named point in time that picture, voice and music share.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub frame: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            frame_rate: Rational::new(30, 1),
            duration: 150,
            precision: Precision::F16,
            tempo: Tempo::default(),
            motion_blur: MotionBlur::default(),
        }
    }
}

/// A connection into an input port from another node's output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub node: NodeId,
    #[serde(default = "out_port")]
    pub port: String,
}

fn out_port() -> String {
    "out".into()
}

impl Link {
    pub fn to(node: impl Into<NodeId>) -> Self {
        Self { node: node.into(), port: out_port() }
    }
}

/// Layer timing: the node is visible in `[start, end)`; media inside it is
/// shifted so that source frame 0 lands on project frame `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: i64,
    pub end: i64,
    #[serde(default)]
    pub offset: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub kind: String,
    pub name: String,
    pub position: [f32; 2],
    #[serde(default)]
    pub params: BTreeMap<String, Param>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<TimeRange>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub bypass: bool,
    /// Locked by the person: no command may change this node.
    #[serde(default, skip_serializing_if = "is_false")]
    pub locked: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Node {
    pub fn param_at(&self, name: &str, frame: f64) -> Option<Value> {
        self.params.get(name).map(|p| p.value_at(frame))
    }

    pub fn visible_at(&self, frame: i64) -> bool {
        self.time.is_none_or(|t| frame >= t.start && frame < t.end)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema: u32,
    pub settings: Settings,
    #[serde(default)]
    pub nodes: BTreeMap<NodeId, Node>,
    /// Named times (e.g. `doc_lands`), by name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub markers: BTreeMap<String, Marker>,
    /// Review comments pinned to a time (and optionally a node).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
}

// ---- collaboration: comments ---------------------------------------------

/// A review note pinned to a frame and optionally a node ("0:43 feels off").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comment {
    pub id: String,
    pub frame: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    /// "user" or the agent's name.
    pub author: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub resolved: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Reply>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub author: String,
    pub text: String,
}

impl Default for Project {
    fn default() -> Self {
        Self { schema: SCHEMA_VERSION, settings: Settings::default(), nodes: BTreeMap::new(), markers: BTreeMap::new(), comments: Vec::new() }
    }
}

impl Project {
    /// Finds a node by id, or by exact name if no id matches.
    pub fn find(&self, id_or_name: &str) -> Option<&Node> {
        self.nodes.get(id_or_name).or_else(|| self.nodes.values().find(|n| n.name == id_or_name))
    }

    /// The node to show or render when none is named: the first viewer node
    /// with an input, else the lowest node in the graph (graphs flow down).
    pub fn default_output(&self) -> Option<&Node> {
        self.nodes
            .values()
            .find(|n| n.kind == "viewer" && !n.inputs.is_empty())
            .or_else(|| self.nodes.values().max_by(|a, b| a.position[1].total_cmp(&b.position[1])))
    }

    /// Nodes that read from `id`, as (node, port) pairs.
    pub fn downstream_links(&self, id: &str) -> Vec<(NodeId, String)> {
        self.nodes
            .values()
            .flat_map(|n| n.inputs.iter().filter(|(_, l)| l.node == id).map(|(p, _)| (n.id.clone(), p.clone())))
            .collect()
    }

    /// True if `from` is reachable upstream of `node` (so linking from -> node
    /// would be fine) -- used for cycle checks: connecting `from` into `to`
    /// creates a cycle iff `to` is upstream of (or equal to) `from`.
    pub fn is_upstream(&self, candidate: &str, of: &str) -> bool {
        let mut stack = vec![of.to_string()];
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if id == candidate {
                return true;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            if let Some(n) = self.nodes.get(&id) {
                stack.extend(n.inputs.values().map(|l| l.node.clone()));
            }
        }
        false
    }
}

impl Settings {
    pub fn seconds(&self, frame: f64) -> f64 {
        frame / self.frame_rate.as_f64()
    }

    pub fn frame_at_seconds(&self, seconds: f64) -> f64 {
        seconds * self.frame_rate.as_f64()
    }

    /// Frames per beat at the project tempo.
    pub fn frames_per_beat(&self) -> f64 {
        self.frame_rate.as_f64() * 60.0 / self.tempo.bpm.max(1e-6)
    }

    /// (bar, beat, fraction of a beat), 1-based like a DAW: frame
    /// `tempo.offset` is bar 1 beat 1.
    pub fn bars_beats(&self, frame: f64) -> (i64, u32, f64) {
        let beats = (frame - self.tempo.offset as f64) / self.frames_per_beat();
        let whole = beats.floor();
        let per_bar = self.tempo.beats_per_bar.max(1) as i64;
        let b = whole as i64;
        (b.div_euclid(per_bar) + 1, (b.rem_euclid(per_bar) + 1) as u32, beats - whole)
    }

    /// Frame of a bar and beat (1-based; `beat` may be fractional).
    pub fn frame_at_bar_beat(&self, bar: i64, beat: f64) -> f64 {
        let beats = (bar - 1) as f64 * self.tempo.beats_per_bar.max(1) as f64 + (beat - 1.0);
        self.tempo.offset as f64 + beats * self.frames_per_beat()
    }
}

impl Project {
    /// Frame of a named marker.
    pub fn marker_frame(&self, name: &str) -> Option<i64> {
        self.markers.get(name).map(|m| m.frame)
    }

    /// Moves a marker and everything attached to it (keyframes now; other
    /// marker-attached data hooks in here). Returns how many keys moved.
    /// Fails if a moved key would land on another key of the same param;
    /// callers apply to a copy, so a failure changes nothing.
    pub fn retime_marker(&mut self, name: &str, new_frame: i64) -> Result<usize, String> {
        let mut moved = 0;
        for node in self.nodes.values_mut() {
            for (pname, p) in node.params.iter_mut() {
                let Param::Animated { keys } = p else { continue };
                let mut changed = false;
                for k in keys.iter_mut() {
                    if k.marker.as_deref() == Some(name) && k.frame != new_frame {
                        k.frame = new_frame;
                        changed = true;
                        moved += 1;
                    }
                }
                if changed {
                    keys.sort_by_key(|k| k.frame);
                    if keys.windows(2).any(|w| w[0].frame == w[1].frame) {
                        return Err(format!(
                            "moving marker {name:?} to frame {new_frame} would put two keyframes of {}.{pname} on one frame; detach or delete one first",
                            node.id
                        ));
                    }
                }
            }
        }
        if let Some(m) = self.markers.get_mut(name) {
            m.frame = new_frame;
        }
        Ok(moved)
    }

    /// Everything except the nodes: the part undo snapshots as a whole.
    pub(crate) fn without_nodes(&self) -> Project {
        Project { nodes: BTreeMap::new(), ..self.clone() }
    }
}
