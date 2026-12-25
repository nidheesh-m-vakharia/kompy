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
}

impl Default for Settings {
    fn default() -> Self {
        Self { width: 1920, height: 1080, frame_rate: Rational::new(30, 1), duration: 150, precision: Precision::F16 }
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
}

impl Default for Project {
    fn default() -> Self {
        Self { schema: SCHEMA_VERSION, settings: Settings::default(), nodes: BTreeMap::new() }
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
