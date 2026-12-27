//! `add_layer`: one call per animated element. Expands into the source, an
//! optional transform for its entrance, a strip (time window and fades) and
//! the stack layer, applied as one undo step. A child of `server`.

use std::collections::BTreeMap;

use kompy_core::{Command, Param, Value, new_id};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{AddNodeArg, KompyServer, ToolResult, fail, ok_json, parse_param};

#[derive(Deserialize, JsonSchema)]
pub struct AddLayerArg {
    /// The element itself, as for add_node (kind, params, id, name, inputs).
    pub source: AddNodeArg,
    /// The stack to add it to (id or name).
    pub stack: String,
    /// First and last-plus-one frame on the stack's clock (default: always).
    /// Media (video, image sequences) plays from its first frame at `start`.
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default)]
    pub end: Option<i64>,
    /// Media frame to show at `start` (default 0), to begin partway in.
    #[serde(default)]
    pub source_in: Option<i64>,
    /// Fades in seconds at the window's ends (default 0).
    #[serde(default)]
    pub fade_in: Option<f64>,
    #[serde(default)]
    pub fade_out: Option<f64>,
    /// Entrance: spring the scale up from 0 at the window's start.
    #[serde(default)]
    pub pop: bool,
    /// Entrance: slide in from this offset [dx, dy] (pixels) over 0.7 s.
    #[serde(default)]
    pub slide: Option<[f64; 2]>,
    /// Scale anchor for pop (default: the source's position param, else the center).
    #[serde(default)]
    pub anchor: Option<[f64; 2]>,
    /// Put the layer in front of the stack's others (default: behind them).
    #[serde(default)]
    pub front: bool,
}

#[tool_router(router = stack_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Add one animated element to a stack in a single call (one undo step): the source node, a transform for its entrance (pop and/or slide), a strip with its time window and fades, connected as a layer of `stack` (behind the others, or in front with front: true). Media plays from its first frame at `start` (or from source_in). Returns the ids it created.")]
    async fn add_layer(&self, Parameters(a): Parameters<AddLayerArg>, peer: Peer<RoleServer>) -> ToolResult {
        let (stack_id, existing, start_s) = {
            let s = self.session.lock();
            let p = s.project();
            let Some(stack) = p.find(&a.stack).filter(|n| n.kind == "stack") else {
                return fail(format!("{:?} is not a stack node; add one with add_node kind \"stack\"", a.stack));
            };
            let mut layers: Vec<(usize, String)> =
                stack.inputs.iter().filter_map(|(k, l)| k.strip_prefix("layers.")?.parse().ok().map(|i: usize| (i, l.node.clone()))).collect();
            layers.sort();
            let fps = p.settings.frame_rate.as_f64().max(1.0);
            (stack.id.clone(), layers, a.start.unwrap_or(0) as f64 / fps)
        };
        let src = a.source;
        let mut params = BTreeMap::new();
        for (k, v) in src.params {
            match parse_param(v, src.name.as_deref().unwrap_or(&src.kind), &k) {
                Ok(p) => {
                    params.insert(k, p);
                }
                Err(e) => return fail(e),
            }
        }
        let source_id = src.id.unwrap_or_else(|| new_id("n"));
        let anchor = a.anchor.or_else(|| params.get("position").and_then(|p| p.value_at(0.0).as_vec2())).unwrap_or([0.0, 0.0]);
        let mut cmds = vec![Command::AddNode { kind: src.kind, id: Some(source_id.clone()), name: src.name, position: src.position, params, inputs: src.inputs }];
        let mut top = source_id.clone();
        let mut transform = None;
        if a.pop || a.slide.is_some() {
            let id = new_id("n");
            let params = BTreeMap::from([("anchor".to_string(), Param::Static(Value::Vec2(anchor)))]);
            cmds.push(Command::AddNode { kind: "transform".into(), id: Some(id.clone()), name: None, position: None, params, inputs: BTreeMap::from([("source".into(), top.clone())]) });
            if a.pop {
                cmds.push(Command::SetExpression { node: id.clone(), param: "scale_xy".into(), expr: format!("popIn({start_s})") });
            }
            if let Some([dx, dy]) = a.slide {
                cmds.push(Command::SetExpression { node: id.clone(), param: "translate".into(), expr: format!("slideIn([{dx}, {dy}], {start_s})") });
            }
            top = id.clone();
            transform = Some(id);
        }
        let strip_id = new_id("n");
        let fades = [("fade_in", a.fade_in), ("fade_out", a.fade_out)]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k.to_string(), Param::Static(Value::Number(v)))))
            .collect();
        cmds.push(Command::AddNode { kind: "strip".into(), id: Some(strip_id.clone()), name: None, position: None, params: fades, inputs: BTreeMap::from([("source".into(), top)]) });
        if a.start.is_some() || a.end.is_some() || a.source_in.is_some() {
            let dur = self.session.lock().project().settings.duration as i64;
            let start = a.start.unwrap_or(0);
            // The strip's offset is where media frame 0 lands on the stack.
            let offset = start - a.source_in.unwrap_or(0);
            let time = kompy_core::TimeRange { start, end: a.end.unwrap_or(dur), offset };
            cmds.push(Command::SetTimeRange { node: strip_id.clone(), time: Some(time) });
        }
        if a.front {
            // Renumber: the new strip becomes layers.0, the others shift back.
            cmds.extend(existing.iter().map(|(i, _)| Command::Disconnect { node: stack_id.clone(), port: format!("layers.{i}") }));
            let order = std::iter::once(strip_id.clone()).chain(existing.into_iter().map(|(_, n)| n));
            cmds.extend(order.enumerate().map(|(i, from)| Command::Connect { from, to: stack_id.clone(), port: format!("layers.{i}") }));
        } else {
            cmds.push(Command::Connect { from: strip_id.clone(), to: stack_id.clone(), port: "layers".into() });
        }
        let r = self.apply_cmd(Command::Batch { commands: cmds }, &peer)?;
        if r.is_error == Some(true) {
            return Ok(r);
        }
        ok_json(json!({"ok": true, "source": source_id, "transform": transform, "strip": strip_id, "stack": stack_id}))
    }
}
