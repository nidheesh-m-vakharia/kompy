use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::anim::Param;
use crate::value::{Rational, Value};

pub type NodeId = String;

/// Current project.json schema version. Bump it together with a migration in
/// `file::migrate`. 2: colors are linear ACEScg (were linear Rec.709).
pub const SCHEMA_VERSION: u32 = 2;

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
    /// Per-layout param values that replace the base ones in that layout
    /// (layout name -> param name -> value).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, BTreeMap<String, Param>>,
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

    /// The param as seen in `layout`: its override there, else the base.
    pub fn effective(&self, layout: Option<&str>, name: &str) -> Option<&Param> {
        layout.and_then(|l| self.overrides.get(l)).and_then(|o| o.get(name)).or_else(|| self.params.get(name))
    }

    /// Whether `name` has an override in `layout`.
    pub fn is_overridden(&self, layout: Option<&str>, name: &str) -> bool {
        layout.and_then(|l| self.overrides.get(l)).is_some_and(|o| o.contains_key(name))
    }

    /// Mutable access to the param as edited in `layout`: in a layout, the
    /// first edit copies the base value into an override (copy on write).
    pub fn effective_mut(&mut self, layout: Option<&str>, name: &str) -> Option<&mut Param> {
        match layout {
            None => self.params.get_mut(name),
            Some(l) => {
                if !self.is_overridden(Some(l), name) {
                    let base = self.params.get(name)?.clone();
                    self.overrides.entry(l.to_string()).or_default().insert(name.to_string(), base);
                }
                self.overrides.get_mut(l).and_then(|o| o.get_mut(name))
            }
        }
    }

    /// Sets the param as edited in `layout` (an override there, else base).
    pub fn set_effective(&mut self, layout: Option<&str>, name: &str, value: Param) {
        match layout {
            None => {
                self.params.insert(name.to_string(), value);
            }
            Some(l) => {
                self.overrides.entry(l.to_string()).or_default().insert(name.to_string(), value);
            }
        }
    }

    pub fn visible_at(&self, frame: i64) -> bool {
        self.time.is_none_or(|t| frame >= t.start && frame < t.end)
    }

    /// For a strip: the frame of its source shown at `frame` on its stack's
    /// clock. At the window start it shows source frame `start - offset`;
    /// from there the source advances by the `speed` param per frame (1 =
    /// normal, 0.5 = slow motion, -1 = reverse, 0 = freeze; keyframed speed
    /// is summed frame by frame, so ramps hold their place). Fractional
    /// source frames show the frame before (no blending). Expressions on
    /// speed are not used for timing.
    pub fn strip_source_frame(&self, frame: i64) -> i64 {
        let t = self.time.unwrap_or(TimeRange { start: 0, end: i64::MAX, offset: 0 });
        let at_start = t.start - t.offset;
        let advance = match self.params.get("speed").map(Param::base) {
            None => (frame - t.start) as f64,
            Some(Param::Static(v)) => (frame - t.start) as f64 * v.as_f64().unwrap_or(1.0),
            Some(p) => {
                // Ramps: the sum of each frame's speed since the window start.
                let speed = |k: i64| p.value_at(k as f64).as_f64().unwrap_or(1.0);
                if frame >= t.start {
                    (t.start..frame).map(speed).sum()
                } else {
                    (frame - t.start) as f64 * speed(t.start)
                }
            }
        };
        at_start + (advance + 1e-9).floor() as i64
    }

    /// The strip's speed at `frame` (1 when unset).
    pub fn strip_speed(&self, frame: i64) -> f64 {
        self.param_at("speed", frame as f64).and_then(|v| v.as_f64()).unwrap_or(1.0)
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
    /// Extra output formats (e.g. a 9:16 "vertical" next to the base 16:9
    /// set in `settings`). Nodes can override params per layout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layouts: Vec<Layout>,
    /// The layout being edited and viewed; `None` is the base format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_layout: Option<String>,
    /// Style-lock rules the check report enforces.
    #[serde(default, skip_serializing_if = "StyleRules::is_empty")]
    pub style: StyleRules,
    /// Review comments pinned to a time (and optionally a node).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub comments: Vec<Comment>,
    /// Voice, music and effects clips on the shared timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<crate::audio::AudioClip>,
}

/// A named output format. The base format is `settings.width/height`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

/// Saved style rules ("one font, this palette, no drop shadows"); `check`
/// warns when a shot breaks them. Empty fields mean "no rule".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StyleRules {
    /// Font families text nodes may use ("" is the system sans).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fonts: Vec<String>,
    /// Most distinct font families in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_fonts: Option<u32>,
    /// Allowed colors (linear RGBA); color params must be within
    /// `palette_tolerance` (Euclidean distance in linear RGB) of one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette: Vec<[f64; 4]>,
    #[serde(default = "default_tolerance")]
    pub palette_tolerance: f64,
    /// Node kinds that must not appear (e.g. "drop_shadow").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forbidden_kinds: Vec<String>,
}

fn default_tolerance() -> f64 {
    0.05
}

impl StyleRules {
    pub fn is_empty(&self) -> bool {
        self.fonts.is_empty() && self.max_fonts.is_none() && self.palette.is_empty() && self.forbidden_kinds.is_empty()
    }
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
        Self {
            schema: SCHEMA_VERSION,
            settings: Settings::default(),
            nodes: BTreeMap::new(),
            markers: BTreeMap::new(),
            layouts: Vec::new(),
            active_layout: None,
            style: StyleRules::default(),
            comments: Vec::new(),
            audio: Vec::new(),
        }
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

    /// The stack `id` is a layer of. Strips and other layers are timed on
    /// that stack's clock.
    pub fn parent_stack(&self, id: &str) -> Option<&Node> {
        self.nodes.values().find(|n| n.kind == "stack" && n.inputs.iter().any(|(p, l)| p.starts_with("layers.") && l.node == id))
    }

    /// Length of a stack's clock in frames: its `length` param, or the
    /// project's duration when that is 0 or unset.
    pub fn stack_length(&self, stack: &Node) -> i64 {
        let len = stack.param_at("length", 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
        if len > 0 { len } else { self.settings.duration as i64 }
    }

    /// The strip that holds a stack (feeds it into a parent stack), if any.
    pub fn holder_strip(&self, stack_id: &str) -> Option<&Node> {
        self.nodes.values().find(|n| n.kind == "strip" && n.inputs.get("source").is_some_and(|l| l.node == stack_id))
    }

    /// Project frame where a stack's clock reads 0: the offsets of the
    /// strips holding it, summed down to a top-level stack.
    pub fn stack_offset(&self, stack_id: &str) -> i64 {
        match self.holder_strip(stack_id) {
            None => 0,
            Some(strip) => {
                let parent = self.parent_stack(&strip.id).map_or(0, |p| self.stack_offset(&p.id));
                parent + strip.time.map_or(0, |t| t.offset)
            }
        }
    }

    /// Where a stack's clock stands at project `frame`. A stack held by a
    /// strip runs at `parent clock - strip offset`, down to a top-level
    /// stack (which runs on project time). `None` while a holding strip is
    /// not showing it.
    pub fn stack_frame(&self, stack_id: &str, frame: i64) -> Option<i64> {
        let Some(strip) = self.holder_strip(stack_id) else { return Some(frame) };
        let parent_frame = match self.parent_stack(&strip.id) {
            Some(p) => self.stack_frame(&p.id, frame)?,
            None => frame,
        };
        strip.visible_at(parent_frame).then(|| strip.strip_source_frame(parent_frame))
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

    pub fn layout(&self, name: &str) -> Option<&Layout> {
        self.layouts.iter().find(|l| l.name == name)
    }

    /// The active layout's name, if it exists.
    pub fn active(&self) -> Option<&str> {
        self.active_layout.as_deref().filter(|n| self.layout(n).is_some())
    }

    pub fn layout_names(&self) -> String {
        let mut v = vec!["base".to_string()];
        v.extend(self.layouts.iter().map(|l| l.name.clone()));
        v.join(", ")
    }

    /// The project as `layout` renders it: that layout's size, and every
    /// node's overrides merged into its params. `None` (or "base") is the
    /// base format. The result has no active layout (it is already applied).
    pub fn for_layout(&self, layout: Option<&str>) -> Result<Project, String> {
        let mut p = self.clone();
        p.active_layout = None;
        let Some(name) = layout.filter(|n| *n != "base") else { return Ok(p) };
        let l = self.layout(name).ok_or_else(|| format!("no layout named {name:?}; layouts: {}", self.layout_names()))?;
        p.settings.width = l.width;
        p.settings.height = l.height;
        for n in p.nodes.values_mut() {
            if let Some(o) = n.overrides.get(name) {
                for (k, v) in o {
                    n.params.insert(k.clone(), v.clone());
                }
            }
        }
        Ok(p)
    }

    /// The project as its active layout renders it (borrowed when the base
    /// format is active).
    pub fn resolved(&self) -> std::borrow::Cow<'_, Project> {
        match self.active() {
            None => std::borrow::Cow::Borrowed(self),
            Some(name) => std::borrow::Cow::Owned(self.for_layout(Some(name)).expect("active layout exists")),
        }
    }

    /// Moves a marker and everything attached to it (keyframes now; other
    /// marker-attached data hooks in here). Returns how many keys moved.
    /// Fails if a moved key would land on another key of the same param;
    /// callers apply to a copy, so a failure changes nothing.
    pub fn retime_marker(&mut self, name: &str, new_frame: i64) -> Result<usize, String> {
        let mut moved = 0;
        for node in self.nodes.values_mut() {
            for (pname, p) in node.params.iter_mut() {
                let Param::Animated { keys } = p.base_mut() else { continue };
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

impl Project {
    /// An audio clip by id, or by exact name if no id matches.
    pub fn find_audio(&self, id_or_name: &str) -> Option<usize> {
        self.audio.iter().position(|c| c.id == id_or_name).or_else(|| self.audio.iter().position(|c| c.name == id_or_name))
    }
}
