//! The MCP tools. Each tool maps to typed `Command`s applied through the
//! shared session; failures come back as tool errors (`isError: true`) whose
//! text says what was wrong and what would be valid.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine;
use kompy_core::policy::PathPolicy;
use kompy_core::{Actor, Command, Interp, NodeKindSpec, Param, ParamType, PathPoint, SharedSession, TimeRange, Value};
use kompy_media::encode::{Chroma, Codec, ExportSettings, FrameEncoding};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, Peer, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::export::{ExportManager, settings_from_export_node};
use crate::{Jobs, RenderFn, RenderJob};

#[path = "fx_tools.rs"]
mod fx_tools;
#[path = "text_tools.rs"]
mod text_tools;
#[path = "asset_tools.rs"]
mod asset_tools;
#[path = "stack_tools.rs"]
mod stack_tools;
#[path = "edit_tools.rs"]
mod edit_tools;
#[path = "timeline_tools.rs"]
mod timeline_tools;
#[path = "track_tools.rs"]
mod track_tools;
#[path = "layout_tools.rs"]
mod layout_tools;
#[path = "collab.rs"]
mod collab;
#[path = "expressions.rs"]
mod expressions;

pub(crate) type ToolResult = Result<CallToolResult, ErrorData>;

pub(crate) fn ok_json(v: Json) -> ToolResult {
    Ok(CallToolResult::success(vec![ContentBlock::text(serde_json::to_string_pretty(&v).unwrap())]))
}

pub(crate) fn fail(msg: impl Into<String>) -> ToolResult {
    Ok(CallToolResult::error(vec![ContentBlock::text(msg.into())]))
}

/// One MCP session's server. Cheap to clone; clones share the session.
#[derive(Clone)]
pub struct KompyServer {
    session: SharedSession,
    render: RenderFn,
    exports: Arc<ExportManager>,
    tracks: Arc<crate::TrackManager>,
    tool_router: ToolRouter<Self>,
}

// ---- tool parameters ---------------------------------------------------

#[derive(Deserialize, JsonSchema)]
pub struct NodeArg {
    /// Node id (e.g. "n_k3v9q2xa") or exact node name.
    pub node: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct KindsArg {
    /// Only describe this kind (e.g. "blur"). Omit to list all.
    #[serde(default)]
    pub kind: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddNodeArg {
    /// Node kind; see list_node_kinds.
    pub kind: String,
    /// Display name (must be unique). Defaults to the kind's label.
    #[serde(default)]
    pub name: Option<String>,
    /// Explicit id, so later calls in a batch can refer to it.
    #[serde(default)]
    pub id: Option<String>,
    /// Graph position [x, y]; graphs flow downward.
    #[serde(default)]
    pub position: Option<[f32; 2]>,
    /// Param name -> value (number, bool, string, [x, y], a color as
    /// [r, g, b, a] in linear ACEScg or "#rrggbb" sRGB hex, or
    /// {"keys": [...]} for animation). Unset params use defaults.
    #[serde(default)]
    pub params: BTreeMap<String, Json>,
    /// Input port name -> upstream node id or name.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ConnectArg {
    /// Upstream node (its output is used).
    pub from: String,
    /// Downstream node.
    pub to: String,
    /// Input port on the downstream node. For a variadic port (a stack's
    /// "layers"), the bare name appends a new link; "layers.2" targets one.
    pub port: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct DisconnectArg {
    pub node: String,
    pub port: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetParamsArg {
    pub node: String,
    /// Param name -> static value, or {"keys": [{"frame", "value", "interp"}]}.
    pub params: BTreeMap<String, Json>,
}

#[derive(Deserialize, JsonSchema)]
pub struct KeyArg {
    pub frame: i64,
    /// Value in the param's type.
    pub value: Json,
    /// "hold", "linear" (default) or "bezier"; applies to the segment after this key.
    #[serde(default)]
    pub interp: Option<String>,
    /// Bezier ease [x1, y1, x2, y2] (CSS cubic-bezier), for interp "bezier".
    #[serde(default)]
    pub ease: Option<[f64; 4]>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetKeyframesArg {
    pub node: String,
    pub param: String,
    /// Keyframes to add or replace (matched by frame).
    pub keys: Vec<KeyArg>,
}

#[derive(Deserialize, JsonSchema)]
pub struct DeleteKeyframesArg {
    pub node: String,
    pub param: String,
    pub frames: Vec<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TimeRangeArg {
    pub node: String,
    /// First visible frame (inclusive). Omit with end to clear the range.
    #[serde(default)]
    pub start: Option<i64>,
    /// End frame (exclusive).
    #[serde(default)]
    pub end: Option<i64>,
    /// Project frame where media source frame 0 lands. Default: unchanged
    /// when the node already has a range (so moving start or end trims),
    /// else `start` (media plays from its first frame).
    #[serde(default)]
    pub offset: Option<i64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MaskPointArg {
    pub x: f64,
    pub y: f64,
    /// Incoming bezier handle, relative to the point.
    #[serde(default)]
    pub in_handle: Option<[f64; 2]>,
    /// Outgoing bezier handle, relative to the point.
    #[serde(default)]
    pub out_handle: Option<[f64; 2]>,
}

#[derive(Deserialize, JsonSchema)]
pub struct MaskPathArg {
    pub node: String,
    /// Path param name; defaults to the node's first path param.
    #[serde(default)]
    pub param: Option<String>,
    /// Points in project pixels.
    pub points: Vec<MaskPointArg>,
    #[serde(default = "yes")]
    pub closed: bool,
    /// If set, keyframes the path at this frame (all keys need the same
    /// point count); otherwise sets it static.
    #[serde(default)]
    pub frame: Option<i64>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
pub struct BatchArg {
    /// Commands, each an object with "op" (add_node, delete_node, connect,
    /// disconnect, set_param, set_expression, clear_expression, set_keyframe,
    /// delete_keyframe, move_keyframes, move_node, rename_node, set_time_range,
    /// set_bypass, set_settings, set_marker, delete_marker, rename_marker,
    /// attach_keyframe, set_override, clear_override, add_comment, batch, ...)
    /// and that op's fields; unknown fields are rejected. E.g. {"op":
    /// "set_param", "node": "Blur", "param": "radius", "value": 20},
    /// {"op": "add_node", "kind": "blur", "id": "b1", "inputs": {"source":
    /// "Plate"}}, {"op": "set_time_range", "node": "Title", "start": 0, "end":
    /// 78} (or "time": {"start", "end", "offset"}; neither clears it),
    /// {"op": "set_settings", "settings": {"duration": 450}} (fields left out
    /// keep their values).
    pub commands: Vec<Json>,
}

#[derive(Deserialize, JsonSchema, Default)]
pub struct RenderArg {
    /// Node to render; defaults to the viewer's input (or the bottom node).
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub frame: Option<i64>,
    /// Alternatives to `frame`: seconds, "bar:beat" at the project tempo, or a marker name.
    #[serde(default)]
    pub time: Option<f64>,
    #[serde(default)]
    pub bars_beats: Option<String>,
    #[serde(default)]
    pub marker: Option<String>,
    /// Resolution scale; defaults to fit within 1024 px (1.0 when `region` is set).
    #[serde(default)]
    pub scale: Option<f32>,
    /// Layout to render ("base", or a name from list_layouts); defaults to the active one.
    #[serde(default)]
    pub layout: Option<String>,
    /// Only this rectangle (project pixels, top-left origin), rendered at
    /// `scale` (default 1.0 = full resolution) to check edges and small text.
    #[serde(default)]
    pub region: Option<crate::frames::Region>,
    /// Apply the project's motion blur (default true).
    #[serde(default)]
    pub motion_blur: Option<bool>,
}

#[derive(Deserialize, JsonSchema, Default)]
pub struct ReferenceArg {
    /// Path to the reference video (inside the project or an approved path).
    pub file: String,
    /// Histogram distance (0..1) counted as a cut; default 0.4.
    #[serde(default)]
    pub cut_threshold: Option<f32>,
}

#[derive(Deserialize, JsonSchema, Default)]
pub struct ExportArg {
    /// An export node to take settings from. Other fields override it.
    #[serde(default)]
    pub export_node: Option<String>,
    /// Layout to export ("base", or a name from list_layouts); defaults to the active one.
    #[serde(default)]
    pub layout: Option<String>,
    /// Node to render (when not using an export node). Defaults to the viewer's input.
    #[serde(default)]
    pub node: Option<String>,
    /// Output path, relative to the project folder. Extension picks the container.
    #[serde(default)]
    pub output: Option<String>,
    /// h264, h265, av1, vp9, prores_422, prores_422_hq, prores_4444, dnxhr_lb,
    /// dnxhr_sq, dnxhr_hq, dnxhr_hqx, dnxhr_444, png, jpeg, tiff, exr, webp, gif.
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub start: Option<i64>,
    /// Exclusive end frame; defaults to the project duration.
    #[serde(default)]
    pub end: Option<i64>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// Output frame rate as [num, den], e.g. [24000, 1001].
    #[serde(default)]
    pub frame_rate: Option<[i64; 2]>,
    /// 0-100, higher is better.
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    #[serde(default)]
    pub bit_depth: Option<u8>,
    /// "420", "422" or "444".
    #[serde(default)]
    pub chroma: Option<String>,
    #[serde(default)]
    pub alpha: Option<bool>,
    /// A node whose media file supplies the audio track.
    #[serde(default)]
    pub audio_from_node: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct JobArg {
    pub job_id: u64,
}

#[derive(Deserialize, JsonSchema, Default)]
pub struct JobOptArg {
    /// Omit to list all jobs.
    #[serde(default)]
    pub job_id: Option<u64>,
}

// ---- helpers -------------------------------------------------------------

pub(crate) fn client_name(peer: &Peer<RoleServer>) -> String {
    peer.peer_info().map(|i| i.client_info.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "agent".into())
}

fn parse_param(v: Json, node: &str, param: &str) -> Result<Param, String> {
    serde_json::from_value::<Param>(v.clone()).map_err(|_| {
        format!(
            "value {v} for {node}.{param} is not a valid param value; use a number, bool, string, [x, y], \
             [r, g, b, a], a path object, or {{\"keys\": [...]}}"
        )
    })
}

fn parse_value(v: Json, what: &str) -> Result<Value, String> {
    serde_json::from_value::<Value>(v.clone())
        .map_err(|_| format!("value {v} for {what} is not valid; use a number, bool, string, [x, y] or [r, g, b, a]"))
}

fn parse_interp(s: &Option<String>) -> Result<Option<Interp>, String> {
    match s.as_deref() {
        None => Ok(None),
        // Whatever core's Interp accepts (serde names), so new kinds of
        // easing reach agents without changes here.
        Some(o) => serde_json::from_value::<Interp>(Json::String(o.to_string())).map(Some).map_err(|_| {
            format!("interp {o:?} is invalid; use hold, linear, bezier or spring (spring: ease[0] is the bounce, 0 to 1)")
        }),
    }
}

/// JSON schema-style description of a node kind's params and ports.
pub fn kind_schema(k: &NodeKindSpec) -> Json {
    let mut props = serde_json::Map::new();
    for p in &k.params {
        let mut s = serde_json::Map::new();
        match &p.ty {
            ParamType::Float { min, max } | ParamType::Int { min, max } => {
                s.insert("type".into(), json!(if matches!(p.ty, ParamType::Int { .. }) { "integer" } else { "number" }));
                if let Some(m) = min {
                    s.insert("minimum".into(), json!(m));
                }
                if let Some(m) = max {
                    s.insert("maximum".into(), json!(m));
                }
            }
            ParamType::Bool => {
                s.insert("type".into(), json!("boolean"));
            }
            ParamType::Color => {
                s.insert(
                    "anyOf".into(),
                    json!([
                        {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "linear ACEScg [r, g, b, a]"},
                        {"type": "string", "pattern": "^#([0-9a-fA-F]{6}|[0-9a-fA-F]{8})$", "description": "sRGB hex, converted to ACEScg"}
                    ]),
                );
                s.insert("format".into(), json!("linear ACEScg RGBA, straight alpha"));
            }
            ParamType::Point => {
                s.insert("type".into(), json!("array"));
                s.insert("items".into(), json!({"type": "number"}));
                s.insert("minItems".into(), json!(2));
                s.insert("maxItems".into(), json!(2));
                s.insert("format".into(), json!("project pixels [x, y]"));
            }
            ParamType::Enum { options } => {
                s.insert("type".into(), json!("string"));
                s.insert("enum".into(), json!(options));
            }
            ParamType::String => {
                s.insert("type".into(), json!("string"));
            }
            ParamType::File => {
                s.insert("type".into(), json!("string"));
                s.insert("format".into(), json!("file path relative to the project folder"));
            }
            ParamType::Path => {
                s.insert("type".into(), json!("object"));
                s.insert("format".into(), json!("bezier path; set with set_mask_path"));
            }
        }
        s.insert("default".into(), serde_json::to_value(&p.default).unwrap());
        s.insert("animatable".into(), json!(p.ty.animatable()));
        let desc = if p.doc.is_empty() { p.label.clone() } else { format!("{}: {}", p.label, p.doc) };
        s.insert("description".into(), json!(desc));
        props.insert(p.name.clone(), Json::Object(s));
    }
    json!({
        "kind": k.kind,
        "label": k.label,
        "category": k.category,
        "doc": k.doc,
        "inputs": k.inputs.iter().map(|i| {
            let mut port = json!({"name": i.name, "label": i.label, "doc": i.doc});
            if i.variadic {
                port["variadic"] = json!(true);
                port["doc"] = json!(format!("Any number of links: \"{0}.0\", \"{0}.1\", ...; connecting to \"{0}\" appends. {1}", i.name, i.doc).trim_end().to_string());
            }
            port
        }).collect::<Vec<_>>(),
        "params": {"type": "object", "properties": props},
    })
}

impl KompyServer {
    pub fn new(session: SharedSession, render: RenderFn) -> Self {
        Self::with_jobs(session, render, Jobs::default())
    }

    /// Shares background jobs (e.g. with the app's export and tracking UI).
    pub fn with_jobs(session: SharedSession, render: RenderFn, jobs: Jobs) -> Self {
        Self { session, render, exports: jobs.exports, tracks: jobs.tracks, tool_router: Self::tool_router() + Self::layout_router() + Self::collab_router() + Self::audio_router() + Self::expression_router() + Self::fx_router() + Self::text_router() + Self::asset_router() + Self::stack_router() + Self::track_router() + Self::edit_router() + Self::timeline_router() }
    }

    pub(crate) fn session(&self) -> &SharedSession {
        &self.session
    }

    pub(crate) fn apply_cmd(&self, cmd: Command, peer: &Peer<RoleServer>) -> ToolResult {
        self.apply(cmd, peer)
    }

    /// Applies a command as the agent, after enforcing the path policy.
    fn apply(&self, mut cmd: Command, peer: &Peer<RoleServer>) -> ToolResult {
        if let Err(e) = self.check_paths(&mut cmd) {
            return fail(e);
        }
        let label = cmd.label();
        let mut s = self.session.lock();
        let before = unknown_fonts(s.project());
        let result = s.apply(cmd, Actor::Agent(client_name(peer)));
        let after = unknown_fonts(s.project());
        drop(s);
        match result {
            Ok(r) => {
                let mut out = json!({"ok": true, "edit": label, "revision": r.revision, "created": r.created});
                // Fonts this edit asked for that are not installed (the renderer falls back silently).
                let warnings: Vec<String> = after
                    .iter()
                    .filter(|w| !before.contains(w))
                    .map(|(node, font)| format!("{node}: font {font:?} is not installed, so the system sans is used; see list_fonts"))
                    .collect();
                if !warnings.is_empty() {
                    out["warnings"] = json!(warnings);
                }
                ok_json(out)
            }
            Err(e) => fail(e.0),
        }
    }

    /// Rewrites every file param an agent sets to its policy-checked form, or
    /// refuses the whole command.
    fn check_paths(&self, cmd: &mut Command) -> Result<(), String> {
        let s = self.session.lock();
        let policy = PathPolicy::new(s.dir());
        let catalog = s.catalog().clone();
        let project = s.project().clone();
        drop(s);
        let mut batch_kinds: BTreeMap<String, String> = BTreeMap::new();
        fn walk(
            cmd: &mut Command,
            policy: &PathPolicy,
            catalog: &kompy_core::Catalog,
            project: &kompy_core::Project,
            batch_kinds: &mut BTreeMap<String, String>,
        ) -> Result<(), String> {
            let is_file = |kind: &str, param: &str| {
                catalog.get(kind).and_then(|k| k.param(param)).is_some_and(|p| matches!(p.ty, ParamType::File))
            };
            let fix = |param: &mut Param| -> Result<(), String> {
                if let Param::Static(Value::String(s)) = param {
                    *s = policy.check(s)?.to_string_lossy().into_owned();
                }
                Ok(())
            };
            match cmd {
                Command::AddNode { kind, id, name, params, .. } => {
                    for (pname, p) in params.iter_mut() {
                        if is_file(kind, pname) {
                            fix(p)?;
                        }
                    }
                    for key in [id.clone(), name.clone()].into_iter().flatten() {
                        batch_kinds.insert(key, kind.clone());
                    }
                }
                Command::SetParam { node, param, value } => {
                    let kind = project.find(node).map(|n| n.kind.clone()).or_else(|| batch_kinds.get(node.as_str()).cloned());
                    if let Some(kind) = kind
                        && is_file(&kind, param)
                    {
                        fix(value)?;
                    }
                }
                Command::Batch { commands } => {
                    for c in commands {
                        walk(c, policy, catalog, project, batch_kinds)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        walk(cmd, &policy, &catalog, &project, &mut batch_kinds)
    }

    fn resolve_node(&self, node: Option<&str>) -> Result<String, String> {
        let s = self.session.lock();
        let p = s.project();
        match node {
            Some(n) => p.find(n).map(|n| n.id.clone()).ok_or_else(|| {
                let names: Vec<String> = p.nodes.values().take(20).map(|n| format!("{} ({})", n.id, n.name)).collect();
                format!("no node with id or name {n:?}; nodes: {}", if names.is_empty() { "(project is empty)".into() } else { names.join(", ") })
            }),
            None => p
                .default_output()
                .map(|n| n.id.clone())
                .ok_or_else(|| "the project is empty; add a node first (see list_node_kinds)".to_string()),
        }
    }
}

#[tool_router]
impl KompyServer {
    #[tool(description = "Read the whole project: settings (size, rational frame rate, duration), every node with params, inputs and time range, plus revision and undo history.")]
    async fn get_project(&self) -> ToolResult {
        let s = self.session.lock();
        ok_json(json!({
            "dir": s.dir().map(|d| d.display().to_string()),
            "revision": s.revision(),
            "project": s.project(),
            "color": {
                "working_space": "ACEScg: scene-linear, AP1 primaries, ACES white; colors are [r, g, b, a] in it (or \"#rrggbb\" sRGB hex)",
                "inputs": "converted from the transfer and gamut each media file declares; a media node's input_transfer and input_gamut params set either explicitly",
                "outputs": {"video": "Rec.709 primaries, BT.1886 gamma 2.4", "stills": "sRGB", "exr": "ACEScg (linear AP1)", "viewer": "sRGB"},
            },
            "history": s.history(),
            "can_redo": s.can_redo(),
        }))
    }

    #[tool(description = "Read one node: its params (static values or keyframes), inputs, time range, its kind's schema, and which nodes read from it. Media nodes also report input_color; video nodes the state of the viewer's scrubbing proxy (none, building, ready, failed), which exports never use.")]
    async fn get_node(&self, Parameters(a): Parameters<NodeArg>) -> ToolResult {
        let s = self.session.lock();
        let p = s.project();
        let Some(n) = p.find(&a.node) else {
            let names: Vec<String> = p.nodes.values().take(20).map(|n| format!("{} ({})", n.id, n.name)).collect();
            return fail(format!("no node with id or name {:?}; nodes: {}", a.node, names.join(", ")));
        };
        let spec = s.catalog().get(&n.kind).map(kind_schema);
        // Expression params with their value at frame 0 (or the error).
        let expressions = expressions::describe_expressions(p, n, 0.0);
        // Media inputs: the color space they decode from, and why.
        let color = kompy_render::color::input_color(s.dir(), n).map(|r| match r {
            Ok(c) => c.to_json(),
            Err(e) => json!({"error": format!("{e:#}")}),
        });
        // Video: the viewer's scrubbing proxy (exports always read the original).
        let proxy = (n.kind == "video")
            .then(|| n.param_at("file", 0.0).and_then(|v| v.as_str().map(String::from)).filter(|f| !f.is_empty()))
            .flatten()
            .zip(s.dir())
            .map(|(file, dir)| json!(kompy_media::proxy::state(dir, &kompy_render::resolve_media(Some(dir), &file))));
        ok_json(json!({"node": n, "kind": spec, "downstream": p.downstream_links(&n.id), "expressions": expressions, "input_color": color, "proxy": proxy}))
    }

    #[tool(description = "Read the timeline: frame rate, duration, each node's time range (layer timing) and keyframes per animated param.")]
    async fn get_timeline(&self) -> ToolResult {
        let s = self.session.lock();
        let p = s.project();
        let layers: Vec<Json> = p
            .nodes
            .values()
            .map(|n| {
                let keys: BTreeMap<&String, Vec<Json>> = n
                    .params
                    .iter()
                    .filter(|(_, v)| v.is_animated())
                    .map(|(k, v)| (k, v.keys().iter().map(|k| json!({"frame": k.frame, "value": k.value, "interp": k.interp})).collect()))
                    .collect();
                let exprs: BTreeMap<&String, &str> = n.params.iter().filter_map(|(k, v)| v.expression().map(|e| (k, e))).collect();
                json!({"id": n.id, "name": n.name, "kind": n.kind, "time": n.time, "bypass": n.bypass, "keyframes": keys, "expressions": exprs})
            })
            .collect();
        ok_json(json!({
            "frame_rate": p.settings.frame_rate,
            "fps": p.settings.frame_rate.as_f64(),
            "duration": p.settings.duration,
            "layers": layers,
        }))
    }

    #[tool(description = "List node kinds (effects, inputs, masks, outputs) with each kind's ports and a JSON schema of its params, including ranges, enums and defaults.")]
    async fn list_node_kinds(&self, Parameters(a): Parameters<KindsArg>) -> ToolResult {
        let catalog = self.session.lock().catalog().clone();
        match a.kind {
            Some(k) => match catalog.get(&k) {
                Some(spec) => ok_json(kind_schema(spec)),
                None => fail(format!("unknown node kind {k:?}; valid kinds: {}", catalog.kind_names())),
            },
            None => ok_json(json!(catalog.kinds().map(kind_schema).collect::<Vec<_>>())),
        }
    }

    #[tool(description = "Add a node, optionally setting params and connecting inputs. Returns the new node id.")]
    async fn add_node(&self, Parameters(a): Parameters<AddNodeArg>, peer: Peer<RoleServer>) -> ToolResult {
        let mut params = BTreeMap::new();
        for (k, v) in a.params {
            match parse_param(v, a.name.as_deref().unwrap_or(&a.kind), &k) {
                Ok(p) => {
                    params.insert(k, p);
                }
                Err(e) => return fail(e),
            }
        }
        self.apply(
            Command::AddNode { kind: a.kind, id: a.id, name: a.name, position: a.position, params, inputs: a.inputs },
            &peer,
        )
    }

    #[tool(description = "Delete a node; links into downstream nodes are removed.")]
    async fn delete_node(&self, Parameters(a): Parameters<NodeArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::DeleteNode { node: a.node }, &peer)
    }

    #[tool(description = "Connect one node's output into another node's input port (replacing any existing link).")]
    async fn connect(&self, Parameters(a): Parameters<ConnectArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::Connect { from: a.from, to: a.to, port: a.port }, &peer)
    }

    #[tool(description = "Disconnect a node's input port.")]
    async fn disconnect(&self, Parameters(a): Parameters<DisconnectArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::Disconnect { node: a.node, port: a.port }, &peer)
    }

    #[tool(description = "Set one or more params on a node, as one undo step. Values replace the param entirely (a static value removes animation).")]
    async fn set_params(&self, Parameters(a): Parameters<SetParamsArg>, peer: Peer<RoleServer>) -> ToolResult {
        let mut commands = Vec::new();
        for (k, v) in a.params {
            match parse_param(v, &a.node, &k) {
                Ok(value) => commands.push(Command::SetParam { node: a.node.clone(), param: k, value }),
                Err(e) => return fail(e),
            }
        }
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Add or replace keyframes on a numeric, color, point or path param, as one undo step. A static param becomes animated.")]
    async fn set_keyframes(&self, Parameters(a): Parameters<SetKeyframesArg>, peer: Peer<RoleServer>) -> ToolResult {
        let mut commands = Vec::new();
        for k in a.keys {
            let value = match parse_value(k.value, &format!("{}.{} @{}", a.node, a.param, k.frame)) {
                Ok(v) => v,
                Err(e) => return fail(e),
            };
            let interp = match parse_interp(&k.interp) {
                Ok(i) => i,
                Err(e) => return fail(e),
            };
            commands.push(Command::SetKeyframe { node: a.node.clone(), param: a.param.clone(), frame: k.frame, value, interp, ease: k.ease });
        }
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Delete keyframes at the given frames. Deleting the last keyframe leaves its value static.")]
    async fn delete_keyframes(&self, Parameters(a): Parameters<DeleteKeyframesArg>, peer: Peer<RoleServer>) -> ToolResult {
        let commands = a
            .frames
            .into_iter()
            .map(|frame| Command::DeleteKeyframe { node: a.node.clone(), param: a.param.clone(), frame })
            .collect();
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Set a node's layer timing: visible from start (inclusive) to end (exclusive); media frame 0 lands at offset. Omit start and end to clear it (always visible). Effects outside their range pass their input through.")]
    async fn set_time_range(&self, Parameters(a): Parameters<TimeRangeArg>, peer: Peer<RoleServer>) -> ToolResult {
        let time = match (a.start, a.end) {
            (None, None) => None,
            (start, end) => {
                let s = self.session.lock();
                let dur = s.project().settings.duration as i64;
                let existing = s.project().find(&a.node).and_then(|n| n.time);
                let start = start.unwrap_or(0);
                Some(TimeRange { start, end: end.unwrap_or(dur), offset: a.offset.or(existing.map(|t| t.offset)).unwrap_or(start) })
            }
        };
        self.apply(Command::SetTimeRange { node: a.node, time }, &peer)
    }

    #[tool(description = "Set a bezier path param (masks, shapes) from points in project pixels, statically or as a keyframe at `frame`.")]
    async fn set_mask_path(&self, Parameters(a): Parameters<MaskPathArg>, peer: Peer<RoleServer>) -> ToolResult {
        let param = match a.param {
            Some(p) => p,
            None => {
                let s = self.session.lock();
                let Some(n) = s.project().find(&a.node) else {
                    return fail(format!("no node with id or name {:?}", a.node));
                };
                let Some(spec) = s.catalog().get(&n.kind) else { return fail("node kind is unknown") };
                match spec.params.iter().find(|p| matches!(p.ty, ParamType::Path)) {
                    Some(p) => p.name.clone(),
                    None => {
                        return fail(format!(
                            "{} ({}) has no path param; mask and shape kinds do (see list_node_kinds)",
                            n.name, n.kind
                        ));
                    }
                }
            }
        };
        let existing: Vec<String> = {
            let s = self.session.lock();
            s.project()
                .find(&a.node)
                .and_then(|n| n.param_at(&param, 0.0))
                .and_then(|v| v.as_path().map(|p| p.points.iter().map(|q| q.id.clone()).collect()))
                .unwrap_or_default()
        };
        let path = kompy_core::BezierPath {
            closed: a.closed,
            points: a
                .points
                .iter()
                .enumerate()
                .map(|(i, p)| PathPoint {
                    // Keep point ids stable across edits when the count matches.
                    id: existing.get(i).cloned().unwrap_or_else(|| kompy_core::new_id("p")),
                    pos: [p.x, p.y],
                    in_handle: p.in_handle.unwrap_or_default(),
                    out_handle: p.out_handle.unwrap_or_default(),
                })
                .collect(),
        };
        let cmd = match a.frame {
            Some(frame) => Command::SetKeyframe { node: a.node, param, frame, value: Value::Path(path), interp: None, ease: None },
            None => Command::SetParam { node: a.node, param, value: Param::Static(Value::Path(path)) },
        };
        self.apply(cmd, &peer)
    }

    #[tool(description = "Apply several commands atomically as ONE undo step: if any command fails, none are applied and the error names the failing command.")]
    async fn apply_batch(&self, Parameters(a): Parameters<BatchArg>, peer: Peer<RoleServer>) -> ToolResult {
        let project = self.session.lock().project().clone();
        let mut commands = Vec::new();
        for (i, c) in a.commands.into_iter().enumerate() {
            match batch_command(c.clone(), &project) {
                Ok(cmd) => commands.push(cmd),
                Err(e) => return fail(format!("batch command {i} ({c}) is not a valid command: {e}")),
            }
        }
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Undo the most recent edit (by anyone).")]
    async fn undo(&self, peer: Peer<RoleServer>) -> ToolResult {
        match self.session.lock().undo(Actor::Agent(client_name(&peer))) {
            Some(label) => ok_json(json!({"undone": label})),
            None => fail("nothing to undo"),
        }
    }

    #[tool(description = "Redo the most recently undone edit.")]
    async fn redo(&self, peer: Peer<RoleServer>) -> ToolResult {
        match self.session.lock().redo(Actor::Agent(client_name(&peer))) {
            Some(label) => ok_json(json!({"redone": label})),
            None => fail("nothing to redo"),
        }
    }

    #[tool(description = "Save the project to its folder (atomically).")]
    async fn save_project(&self) -> ToolResult {
        match self.session.lock().save(None) {
            Ok(dir) => ok_json(json!({"saved": dir.display().to_string()})),
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(description = "Render a frame of any node and return it as a PNG image, so you can see the result. The same time always gives the same picture. Give the time as frame, time (seconds), bars_beats (\"bar:beat\") or marker. Set region {x, y, w, h} (project pixels) to inspect edges or small text at full resolution. Defaults: the viewer's node, frame 0, scaled to fit 1024 px, with the project's motion blur.")]
    async fn render_frame(&self, Parameters(a): Parameters<RenderArg>) -> ToolResult {
        let node = match self.resolve_node(a.node.as_deref()) {
            Ok(n) => n,
            Err(e) => return fail(e),
        };
        let (project, dir) = {
            let s = self.session.lock();
            let layout = a.layout.clone().or_else(|| s.project().active().map(String::from));
            let project = match s.project().for_layout(layout.as_deref()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            (Arc::new(project), s.dir().map(|d| d.to_path_buf()))
        };
        let spec = crate::frames::TimeSpec { frame: a.frame, time: a.time, bars_beats: a.bars_beats, marker: a.marker };
        let frame = match spec.resolve(&project, 0) {
            Ok(f) => f,
            Err(e) => return fail(e),
        };
        let longest = project.settings.width.max(project.settings.height) as f32;
        let default_scale = if a.region.is_some() { 1.0 } else { (1024.0 / longest).min(1.0) };
        let scale = a.scale.unwrap_or(default_scale).clamp(0.01, 4.0);
        let render = self.render.clone();
        let job = RenderJob {
            project: project.clone(),
            dir,
            node: node.clone(),
            frame,
            scale,
            encoding: FrameEncoding::SrgbStraight,
            motion_blur: a.motion_blur.unwrap_or(true),
        };
        let pixels = match tokio::task::spawn_blocking(move || render(job)).await {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => return fail(format!("render of {node} at frame {frame} failed: {e:#}")),
            Err(e) => return fail(format!("render task failed: {e}")),
        };
        let pixels = match a.region {
            Some(r) => match crate::frames::crop(&pixels, &project, r, scale) {
                Ok(p) => p,
                Err(e) => return fail(e),
            },
            None => pixels,
        };
        let mut png = Vec::new();
        if let Err(e) = pixels.to_rgba8().write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png) {
            return fail(format!("PNG encoding failed: {e}"));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let tc = crate::frames::timecode(&project, frame);
        Ok(CallToolResult::success(vec![
            ContentBlock::text(format!("node {node}, frame {frame} ({tc}), {}x{} (scale {scale:.3})", pixels.width, pixels.height)),
            ContentBlock::image(b64, "image/png"),
        ]))
    }

    #[tool(description = "A contact sheet: thumbnails over a time range in one PNG grid, each labeled with its timecode and frame. The fastest way to 'watch' a stretch of the film. start/end take frame, time, bars_beats or marker; step defaults to about 24 cells.")]
    async fn contact_sheet(&self, Parameters(a): Parameters<crate::frames::SheetArg>) -> ToolResult {
        let node = match self.resolve_node(a.node.as_deref()) {
            Ok(n) => n,
            Err(e) => return fail(e),
        };
        let (project, dir) = {
            let s = self.session.lock();
            (Arc::new(s.project().clone()), s.dir().map(|d| d.to_path_buf()))
        };
        let render = self.render.clone();
        let n2 = node.clone();
        let sheet = match tokio::task::spawn_blocking(move || crate::frames::contact_sheet(&render, project, dir, &n2, &a)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return fail(format!("contact sheet of {node} failed: {e:#}")),
            Err(e) => return fail(format!("render task failed: {e}")),
        };
        let mut png = Vec::new();
        if let Err(e) = sheet.image.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png) {
            return fail(format!("PNG encoding failed: {e}"));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        Ok(CallToolResult::success(vec![
            ContentBlock::text(format!("node {node}, {} cells, frames {:?}", sheet.frames.len(), sheet.frames)),
            ContentBlock::image(b64, "image/png"),
        ]))
    }

    #[tool(description = "Check the film and get a report to act on: blank and frozen frames, unsafe flashing (WCAG 2.3.1), abrupt changes, boredom, text cropped or overlapping, low text contrast, style-lock violations, and how far keys are from markers (ms). Each issue has a time, an element, a message and a fix. All thresholds are optional arguments.")]
    async fn check(&self, Parameters(a): Parameters<crate::check::CheckOptions>) -> ToolResult {
        let node = match self.resolve_node(a.node.as_deref()) {
            Ok(n) => n,
            Err(e) => return fail(e),
        };
        let (project, dir) = {
            let s = self.session.lock();
            (Arc::new(s.project().clone()), s.dir().map(|d| d.to_path_buf()))
        };
        let render = self.render.clone();
        let n2 = node.clone();
        match tokio::task::spawn_blocking(move || crate::check::run(&render, project, dir, &n2, a)).await {
            Ok(Ok(report)) => ok_json(serde_json::to_value(report).unwrap()),
            Ok(Err(e)) => fail(format!("check of {node} failed: {e:#}")),
            Err(e) => fail(format!("check task failed: {e}")),
        }
    }

    #[tool(description = "Study a reference video: shot boundaries and lengths, average and median shot length, cuts per 10 s (pacing), palette per shot, brightness, saturation, and push-in/pull-out estimates.")]
    async fn analyze_reference(&self, Parameters(a): Parameters<ReferenceArg>) -> ToolResult {
        let path = {
            let s = self.session.lock();
            match PathPolicy::new(s.dir()).check(&a.file) {
                Ok(p) => p,
                Err(e) => return fail(e),
            }
        };
        let threshold = a.cut_threshold.unwrap_or(0.4).clamp(0.05, 0.95);
        match tokio::task::spawn_blocking(move || kompy_media::analysis::analyze_reference(&path, threshold)).await {
            Ok(Ok(r)) => ok_json(serde_json::to_value(r).unwrap()),
            Ok(Err(e)) => fail(format!("{e:#}")),
            Err(e) => fail(format!("analysis task failed: {e}")),
        }
    }

    #[tool(description = "Start an export (video, image sequence, still or GIF). Settings are validated first; every invalid combination is reported with a fix and nothing starts. Returns a job id for export_status.")]
    async fn export_start(&self, Parameters(a): Parameters<ExportArg>) -> ToolResult {
        let (project, dir, policy) = {
            let s = self.session.lock();
            let layout = a.layout.clone().or_else(|| s.project().active().map(String::from));
            let project = match s.project().for_layout(layout.as_deref()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            (Arc::new(project), s.dir().map(|d| d.to_path_buf()), PathPolicy::new(s.dir()))
        };
        let base = match &a.export_node {
            Some(id) => {
                let Some(n) = project.find(id) else { return fail(format!("no node with id or name {id:?}")) };
                match settings_from_export_node(&project, n, dir.as_deref()) {
                    Ok(s) => Some((n.id.clone(), s)),
                    Err(e) => return fail(e),
                }
            }
            None => None,
        };
        let node = match (&base, &a.node) {
            (_, Some(n)) => match self.resolve_node(Some(n)) {
                Ok(n) => n,
                Err(e) => return fail(e),
            },
            (Some((id, _)), None) => id.clone(),
            (None, None) => match self.resolve_node(None) {
                Ok(n) => n,
                Err(e) => return fail(e),
            },
        };
        let mut s = match base {
            Some((_, s)) => s,
            None => {
                let codec = match Codec::parse(a.codec.as_deref().unwrap_or("h264")) {
                    Ok(c) => c,
                    Err(e) => return fail(e),
                };
                let Some(out) = &a.output else {
                    return fail("export_start needs an output path (e.g. \"renders/title.mp4\") or an export_node");
                };
                ExportSettings {
                    output: out.into(),
                    codec,
                    start: 0,
                    end: project.settings.duration as i64,
                    width: None,
                    height: None,
                    frame_rate: None,
                    quality: None,
                    bitrate_kbps: None,
                    bit_depth: None,
                    chroma: None,
                    alpha: false,
                    hardware: true,
                    audio_from: None,
                    audio_offset_seconds: 0.0,
                }
            }
        };
        if let Some(c) = &a.codec {
            match Codec::parse(c) {
                Ok(c) => s.codec = c,
                Err(e) => return fail(e),
            }
        }
        if let Some(o) = &a.output {
            s.output = o.into();
        }
        // Agents may only write inside the project folder or approved paths.
        match policy.check(&s.output.to_string_lossy()) {
            Ok(p) => {
                s.output = match &dir {
                    Some(d) if p.is_relative() => d.join(p),
                    _ => p,
                }
            }
            Err(e) => return fail(e),
        }
        // The path is allowed, so its folder may be created (agents have no
        // other way to make one, e.g. renders/ inside the project).
        if let Some(parent) = s.output.parent()
            && !parent.as_os_str().is_empty()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return fail(format!("could not create the output folder {}: {e}", parent.display()));
        }
        if let Some(v) = a.start {
            s.start = v;
        }
        if let Some(v) = a.end {
            s.end = v;
        }
        s.width = a.width.or(s.width);
        s.height = a.height.or(s.height);
        if let Some([n, d]) = a.frame_rate {
            s.frame_rate = Some(kompy_core::Rational::new(n, d));
        }
        s.quality = a.quality.or(s.quality);
        s.bitrate_kbps = a.bitrate_kbps.or(s.bitrate_kbps);
        s.bit_depth = a.bit_depth.or(s.bit_depth);
        if let Some(c) = &a.chroma {
            s.chroma = Some(match c.as_str() {
                "420" => Chroma::C420,
                "422" => Chroma::C422,
                "444" => Chroma::C444,
                o => return fail(format!("chroma {o:?} is invalid; use \"420\", \"422\" or \"444\"")),
            });
        }
        if let Some(al) = a.alpha {
            s.alpha = al;
        }
        if let Some(src) = &a.audio_from_node {
            let Some(n) = project.find(src) else { return fail(format!("no node with id or name {src:?}")) };
            let Some(file) = n.param_at("file", 0.0).and_then(|v| v.as_str().map(String::from)).filter(|f| !f.is_empty()) else {
                return fail(format!("{} ({}) has no media file to take audio from", n.name, n.kind));
            };
            let path = match &dir {
                Some(d) if std::path::Path::new(&file).is_relative() => d.join(&file),
                _ => file.into(),
            };
            let offset = n.time.map_or(0, |t| t.offset);
            s.audio_from = Some(path);
            s.audio_offset_seconds = (s.start - offset) as f64 / project.settings.frame_rate.as_f64();
        }
        match self.exports.start(project, dir, node.clone(), s, self.render.clone()) {
            Ok(id) => ok_json(json!({"job_id": id, "node": node, "status": self.exports.info(id)})),
            Err(problems) => fail(format!(
                "export settings are invalid; nothing was started:\n{}",
                problems.iter().map(|p| format!("- {} Fix: {}", p.message, p.fix)).collect::<Vec<_>>().join("\n")
            )),
        }
    }

    #[tool(description = "Progress of export jobs: frames done/total and state (running, done, cancelled, failed with reason).")]
    async fn export_status(&self, Parameters(a): Parameters<JobOptArg>) -> ToolResult {
        match a.job_id {
            Some(id) => match self.exports.info(id) {
                Some(i) => ok_json(json!(i)),
                None => fail(format!("no export job {id}; jobs: {:?}", self.exports.list().iter().map(|j| j.id).collect::<Vec<_>>())),
            },
            None => ok_json(json!(self.exports.list())),
        }
    }

    #[tool(description = "Cancel a running export; its partial output file is removed.")]
    async fn export_cancel(&self, Parameters(a): Parameters<JobArg>) -> ToolResult {
        if self.exports.cancel(a.job_id) { ok_json(json!({"cancelling": a.job_id})) } else { fail(format!("no export job {}", a.job_id)) }
    }

    #[tool(description = "List export codecs and which encoder this machine would use for each (VideoToolbox hardware encoders preferred), plus the ffmpeg version.")]
    async fn list_encoders(&self) -> ToolResult {
        let enc = self.exports.encoders();
        ok_json(json!({
            "ffmpeg": enc.ffmpeg,
            "codecs": enc.summary().into_iter().map(|(c, e)| json!({"codec": c.name(), "encoder": e})).collect::<Vec<_>>(),
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for KompyServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new("kompy", env!("CARGO_PKG_VERSION")))
            .with_instructions(
            "Kompy is a node compositor. Inspect with get_project / list_node_kinds, edit with add_node, connect, \
             set_params, set_keyframes, set_mask_path or apply_batch (atomic, one undo step), look at results with \
             render_frame, and export with export_start. Graphs flow downward; the viewer node shows its input. Your \
             edits appear live in the person's editor, marked as yours, and they can undo them.\n\n\
             COLOR: Kompy works in one fixed color space, scene-linear ACEScg (AP1 primaries), premultiplied. Color \
             params are [r, g, b, a] in linear ACEScg, NOT sRGB: [1, 0, 0, 1] is ACEScg red, more saturated than sRGB \
             red. To use an sRGB/hex color, pass a string like \"#ff6600\" and Kompy converts it. Media is converted \
             into ACEScg from the color space its file declares (video tags and camera log metadata, ICC profiles, EXR \
             chromaticities); a media node's input_transfer (gamma or log curve) and input_gamut (primaries) params set \
             either half explicitly when a file is mis-tagged (check warns with colorspace_assumed). Exports convert out by format: video Rec.709 gamma 2.4, stills sRGB, EXR stays ACEScg.",
        )
    }
}

/// One `apply_batch` entry as a core command. Accepts the single tools'
/// shapes where they differ from core (`set_time_range` with start/end/offset,
/// partial `set_settings`), and rejects fields the op does not have, so a
/// mistyped command fails instead of silently doing something else.
pub(crate) fn batch_command(mut c: Json, project: &kompy_core::Project) -> Result<Command, String> {
    let obj = c.as_object_mut().ok_or("each command must be a JSON object with an \"op\"")?;
    let op = obj.get("op").and_then(Json::as_str).ok_or_else(|| format!("missing \"op\"; ops: {}", kompy_core::COMMAND_OPS.join(", ")))?.to_string();
    if !kompy_core::COMMAND_OPS.contains(&op.as_str()) {
        return Err(format!("unknown op {op:?}; ops: {}", kompy_core::COMMAND_OPS.join(", ")));
    }
    match op.as_str() {
        "set_time_range" if !obj.contains_key("time") => {
            let num = |o: &serde_json::Map<String, Json>, k: &str| o.get(k).and_then(Json::as_i64);
            let (start, end, offset) = (num(obj, "start"), num(obj, "end"), num(obj, "offset"));
            for k in ["start", "end", "offset"] {
                obj.remove(k);
            }
            let time = match (start, end) {
                (None, None) => Json::Null,
                _ => json!({"start": start.unwrap_or(0), "end": end.unwrap_or(project.settings.duration as i64), "offset": offset.unwrap_or(0)}),
            };
            obj.insert("time".into(), time);
        }
        "set_settings" => {
            let mut base = serde_json::to_value(&project.settings).map_err(|e| e.to_string())?;
            if let Some(patch) = obj.get("settings") {
                merge_json(&mut base, patch);
            }
            obj.insert("settings".into(), base);
        }
        "batch" => {
            let inner = obj.get("commands").and_then(Json::as_array).cloned().unwrap_or_default();
            let commands = inner.into_iter().map(|c| batch_command(c, project)).collect::<Result<Vec<_>, _>>()?;
            return Ok(Command::Batch { commands });
        }
        _ => {}
    }
    let given: Vec<String> = obj.keys().filter(|k| *k != "op").cloned().collect();
    let cmd: Command = serde_json::from_value(c).map_err(|e| format!("{e} (op {op:?}; given: {})", given.join(", ")))?;
    let known = serde_json::to_value(&cmd).map_err(|e| e.to_string())?;
    let known: Vec<String> = known.as_object().map(|o| o.keys().filter(|k| *k != "op").cloned().collect()).unwrap_or_default();
    let unknown: Vec<&String> = given.iter().filter(|k| !known.contains(k)).collect();
    if !unknown.is_empty() {
        return Err(format!("op {op:?} has no field {}; its fields: {}", unknown.iter().map(|k| format!("{k:?}")).collect::<Vec<_>>().join(", "), known.join(", ")));
    }
    Ok(cmd)
}

/// Overlays `patch` on `base`: objects merge key by key, anything else replaces.
fn merge_json(base: &mut Json, patch: &Json) {
    match (base, patch) {
        (Json::Object(b), Json::Object(p)) => {
            for (k, v) in p {
                match b.get_mut(k) {
                    Some(slot) => merge_json(slot, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, p) => *b = p.clone(),
    }
}

/// Text nodes whose font family is not installed, as (node name, family).
fn unknown_fonts(project: &kompy_core::Project) -> Vec<(String, String)> {
    project
        .nodes
        .values()
        .filter(|n| n.kind == "text")
        .filter_map(|n| n.param_at("font", 0.0).and_then(|v| v.as_str().map(String::from)).map(|f| (n.name.clone(), f)))
        .filter(|(_, f)| !text_tools::font_installed(f))
        .collect()
}
