//! Layout (16:9 / 9:16 from one project) and character tools. A child of
//! `server`, so it shares its helpers; merged into the server's router.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, fail, ok_json};
use kompy_core::{Command, Param};

#[derive(Deserialize, JsonSchema)]
pub struct SetLayoutArg {
    /// Layout to edit and view: a layout name, or "base" for the base format.
    pub name: String,
    /// Create the layout with this size first if it does not exist, e.g. [1080, 1920].
    #[serde(default)]
    pub create: Option<[u32; 2]>,
}

#[derive(Deserialize, JsonSchema)]
pub struct OverrideArg {
    pub node: String,
    pub layout: String,
    pub param: String,
    /// The value in that layout only (static value, or {"keys": [...]}).
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CharacterArg {
    /// A character node (id or name).
    pub node: String,
}

#[tool_router(router = layout_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "List output layouts: the base format (project size) plus extra formats such as a 9:16 'vertical', which layout is active, and which node params are overridden in each.")]
    async fn list_layouts(&self) -> ToolResult {
        let s = self.session.lock();
        let p = s.project();
        let mut layouts = vec![json!({"name": "base", "width": p.settings.width, "height": p.settings.height})];
        for l in &p.layouts {
            let overrides: Vec<String> = p
                .nodes
                .values()
                .flat_map(|n| n.overrides.get(&l.name).into_iter().flat_map(move |o| o.keys().map(move |k| format!("{}.{k}", n.name))))
                .collect();
            layouts.push(json!({"name": l.name, "width": l.width, "height": l.height, "overrides": overrides}));
        }
        ok_json(json!({"active": p.active().unwrap_or("base"), "layouts": layouts}))
    }

    #[tool(description = "Make a layout active (edits to params then apply only to it, as overrides; renders use its size). Pass create: [w, h] to add it first, e.g. {\"name\": \"vertical\", \"create\": [1080, 1920]}. \"base\" returns to the base format.")]
    async fn set_layout(&self, Parameters(a): Parameters<SetLayoutArg>, peer: Peer<RoleServer>) -> ToolResult {
        let exists = a.name == "base" || self.session.lock().project().layout(&a.name).is_some();
        let mut commands = Vec::new();
        if !exists {
            let Some([w, h]) = a.create else {
                let names = self.session.lock().project().layout_names();
                return fail(format!("no layout named {:?}; layouts: {names}. Pass create: [width, height] to add it", a.name));
            };
            commands.push(Command::AddLayout { name: a.name.clone(), width: w, height: h });
        }
        commands.push(Command::SetActiveLayout { name: Some(a.name) });
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Set a node param's value in one layout only (e.g. move a title higher in 'vertical'). Omit value to copy the current base value into an override.")]
    async fn set_override(&self, Parameters(a): Parameters<OverrideArg>, peer: Peer<RoleServer>) -> ToolResult {
        let value = match a.value {
            Some(v) => match serde_json::from_value::<Param>(v) {
                Ok(p) => p,
                Err(e) => return fail(format!("value is not a param value ({e}); use a number, [x, y], [r, g, b, a], a string, or {{\"keys\": [...]}}")),
            },
            None => {
                let s = self.session.lock();
                match s.project().find(&a.node).and_then(|n| n.params.get(&a.param)) {
                    Some(v) => v.clone(),
                    None => return fail(format!("no param {:?} on node {:?}", a.param, a.node)),
                }
            }
        };
        self.apply(Command::SetOverride { node: a.node, layout: a.layout, param: a.param, value }, &peer)
    }

    #[tool(description = "Remove a layout override so the param follows the base value again.")]
    async fn clear_override(&self, Parameters(a): Parameters<OverrideArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::ClearOverride { node: a.node, layout: a.layout, param: a.param }, &peer)
    }

    #[tool(description = "Describe a character node's sheet: parts (rotatable with part_N/angle_N around pivot_<part>), poses, mouth shapes (visemes), whether it can blink, and contact points other layers can follow with a Transform's follow param (\"node:point\").")]
    async fn get_character(&self, Parameters(a): Parameters<CharacterArg>) -> ToolResult {
        let (node, dir) = {
            let s = self.session.lock();
            (s.project().find(&a.node).cloned(), s.dir().map(|d| d.to_path_buf()))
        };
        let Some(node) = node else { return fail(format!("no node with id or name {:?}", a.node)) };
        if node.kind != "character" {
            return fail(format!("{} is a {} node, not a character", node.id, node.kind));
        }
        let file = node.param_at("file", 0.0).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        if file.is_empty() {
            return fail(format!("character {} has no sheet file set", node.id));
        }
        let path = kompy_render::resolve_media(dir.as_deref(), &file);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => return fail(format!("reading {}: {e}", path.display())),
        };
        match kompy_render::character::inspect(&text) {
            Ok(sheet) => ok_json(json!({"node": node.id, "file": file, "sheet": sheet})),
            Err(e) => fail(format!("{e:#}")),
        }
    }
}
