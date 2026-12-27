//! Expression tools: drive any number, point or color param with a
//! JavaScript expression (like After Effects expressions). A child module of
//! `server` so it uses the server's command path.

use std::sync::OnceLock;

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::{KompyServer, ToolResult, fail};
use kompy_core::{Command, Project};
use kompy_script::ScriptEngine;

/// Examples quoted in error messages so an agent can correct itself.
const EXAMPLES: &str = "examples: `value + Math.sin(time * 2) * 20` (number), `wiggle(2, 30)` (wiggles the current value), \
`[value[0] + time * 100, value[1]]` (point), `ease(time, 0, 1, 0, 360)` (number, eased over the first second), \
`param('Logo', 'translate')` (follow another layer), `loopCycle()` (repeat the keyframes)";

/// One engine for checks and previews in this process (the renderer has its
/// own). QuickJS calls are serialized inside rquickjs.
fn engine() -> Result<&'static ScriptEngine, String> {
    static ENGINE: OnceLock<Result<ScriptEngine, String>> = OnceLock::new();
    ENGINE.get_or_init(ScriptEngine::new).as_ref().map_err(|e| e.clone())
}

/// Expressions on a node with their value at `frame` (or the error).
pub(crate) fn describe_expressions(project: &Project, node: &kompy_core::Node, frame: f64) -> Json {
    let mut out = serde_json::Map::new();
    for (name, p) in &node.params {
        let Some(expr) = p.expression() else { continue };
        let resolved = match engine() {
            Ok(e) => match e.resolve(project, &node.id, name, frame) {
                Ok(v) => json!({"value": v}),
                Err(err) => json!({"error": err.to_string()}),
            },
            Err(err) => json!({"error": err}),
        };
        out.insert(name.clone(), json!({"expr": expr, "frame": frame, "resolved": resolved}));
    }
    Json::Object(out)
}

#[derive(Deserialize, JsonSchema)]
pub struct SetExpressionArg {
    /// Node id or name.
    pub node: String,
    /// A number, point or color param, e.g. "translate", "rotate", "color".
    pub param: String,
    /// JavaScript returning the param's value each frame. Reads `time`
    /// (seconds), `frame`, `fps`, `duration`, `value` (the static or keyframed
    /// value), `self`, `markers`, and helpers such as wiggle, noise, random,
    /// clamp, mix, linear, ease, easeIn, easeOut, spring, pingpong,
    /// valueAtTime, loopCycle and param(node, param[, time]). Several
    /// statements are fine; the last one's value is the result.
    pub expr: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ClearExpressionArg {
    pub node: String,
    pub param: String,
}

#[tool_router(router = expression_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(
        description = "Drive a number, point or color param with a JavaScript expression (like After Effects): it runs every frame and reads `time`, `value` (the static or keyframed value), `markers`, other layers via param(), and helpers like wiggle/ease/spring/loopCycle. Color values are [r, g, b, a] in linear ACEScg (not sRGB). Checked at the first, middle and last frame before it is applied; one undo step. See docs/expressions.md."
    )]
    async fn set_expression(&self, Parameters(a): Parameters<SetExpressionArg>, peer: Peer<RoleServer>) -> ToolResult {
        let engine = match engine() {
            Ok(e) => e,
            Err(e) => return fail(format!("the expression engine is unavailable: {e}")),
        };
        if let Err((line, col, msg)) = engine.check_syntax(&a.expr) {
            let at = match (line, col) {
                (Some(l), Some(c)) => format!(" at line {l}, column {c}"),
                (Some(l), None) => format!(" at line {l}"),
                _ => String::new(),
            };
            return fail(format!("the expression does not parse{at}: {msg}; {EXAMPLES}"));
        }
        let cmd = Command::SetExpression { node: a.node.clone(), param: a.param.clone(), expr: a.expr.clone() };
        // Try it on a copy first: runtime errors (wrong type, unknown names,
        // cycles) are reported now instead of at render time.
        let trial = {
            let s = self.session.lock();
            let mut p = s.project().clone();
            if let Err(e) = kompy_core::command::apply(&mut p, s.catalog(), &cmd, &mut Default::default()) {
                return fail(e.0);
            }
            p
        };
        let Some(node) = trial.find(&a.node) else { return fail(format!("no node with id or name {:?}", a.node)) };
        let last = trial.settings.duration.saturating_sub(1) as f64;
        for frame in [0.0, (last / 2.0).floor(), last] {
            if let Err(e) = engine.resolve(&trial, &node.id, &a.param, frame) {
                return fail(format!("{e} (at frame {frame}); nothing was changed; {EXAMPLES}"));
            }
        }
        self.apply(cmd, &peer)
    }

    #[tool(description = "Remove a param's expression; it keeps its static or keyframed value. One undo step.")]
    async fn clear_expression(&self, Parameters(a): Parameters<ClearExpressionArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::ClearExpression { node: a.node, param: a.param }, &peer)
    }
}
