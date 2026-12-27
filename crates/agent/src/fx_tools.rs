//! Effect-file tools: list, read, create and update script-driven effects
//! (GLSL/WGSL shader files that become `fx.*` nodes). A child of `server`;
//! merged into the server's router.

use std::sync::Arc;

use kompy_render::fx::{self, Origin};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, fail, ok_json};

#[derive(Deserialize, JsonSchema)]
pub struct EffectArg {
    /// The effect: its node kind ("fx.plasma") or file stem ("plasma").
    pub effect: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct CreateEffectArg {
    /// Display name; the file stem and node kind derive from it
    /// ("Chromatic Wave" -> effects/chromatic_wave.glsl, fx.chromatic_wave).
    pub name: String,
    /// The whole effect file: header comment lines, then GLSL with
    /// `void mainImage(out vec4 fragColor, in vec2 fragCoord)` or WGSL with
    /// `fn main_image(frag_coord: vec2<f32>) -> vec4<f32>`. Omit for a template.
    #[serde(default)]
    pub code: Option<String>,
    /// "project" (default; the project's effects/ folder) or "library" (the
    /// person's effect library, shared by every project).
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct UpdateEffectArg {
    /// The effect to replace: "fx.<stem>" or "<stem>" (project or library).
    pub effect: String,
    /// The new contents of the whole file.
    pub code: String,
}

const FORMAT: &str = "Header lines: // @kompy name=\"Name\" category=\"Stylize\" inputs=1 color=display, then one \
// @param <float|int|bool|color|point|enum> <name> = <default> [min, max | options] \"doc\" per param. \
GLSL gets ShaderToy uniforms (iResolution, iTime, iTimeDelta, iFrame, iChannel0..3, iChannelResolution) plus uProgress \
and uFrameRate, fragCoord with the origin at the bottom-left; color=display means straight sRGB in and out (Kompy converts from and to its ACEScg working space); color=linear means linear ACEScg, premultiplied.";

impl KompyServer {
    /// Points the effect registry at this session's project folder.
    fn sync_effect_dir(&self) {
        let dir = self.session.lock().dir().map(|d| d.to_path_buf());
        if fx::registry().project_dir() != dir {
            fx::registry().set_project_dir(dir.as_deref());
        }
    }

    /// Rebuilds the session's node kinds after effects changed.
    fn refresh_catalog(&self) -> Result<(), String> {
        let kinds = kompy_render::kinds::load_kinds().map_err(|e| format!("{e:#}"))?;
        self.session.lock().set_catalog(Arc::new(kompy_render::kinds::catalog_of(&kinds)));
        Ok(())
    }

    fn find_effect(&self, name: &str) -> Option<Arc<fx::Effect>> {
        let kind = if name.starts_with("fx.") { name.to_string() } else { format!("fx.{name}") };
        fx::registry().get(&kind)
    }

    fn effect_json(e: &fx::Effect) -> serde_json::Value {
        json!({
            "kind": e.kind,
            "name": e.label,
            "category": e.category,
            "doc": e.doc,
            "source": e.origin,
            "file": e.path.as_ref().map(|p| p.display().to_string()),
            "language": match e.lang { fx::Lang::Glsl => "glsl", fx::Lang::Wgsl => "wgsl" },
            "color": match e.color { fx::ColorMode::Display => "display", fx::ColorMode::Linear => "linear" },
            "inputs": e.inputs.iter().map(|p| &p.name).collect::<Vec<_>>(),
            "params": e.params,
        })
    }

    fn write_effect(&self, stem: &str, code: &str, scope: Origin) -> ToolResult {
        let (path, errors) = match fx::registry().write(stem, code, scope) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        if let Err(e) = self.refresh_catalog() {
            return fail(e);
        }
        ok_json(json!({
            "kind": format!("fx.{stem}"),
            "file": path.display().to_string(),
            "compiles": errors.is_empty(),
            "errors": errors,
            "hint": if errors.is_empty() { "add it with add_node {\"kind\": \"fx.<stem>\"}; it re-renders live when the file changes".to_string() } else { "fix the listed lines and call update_effect".to_string() },
        }))
    }
}

#[tool_router(router = fx_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "List script-driven effects (GLSL/WGSL shader files that are fx.* node kinds): built-in, the person's library and this project's effects/ folder, with inputs, param schemas and any files that failed to load. Effects with inputs are filters; with none they are layers/generators.")]
    async fn list_effects(&self) -> ToolResult {
        self.sync_effect_dir();
        let r = fx::registry();
        let effects: Vec<_> = r.effects().iter().map(|e| Self::effect_json(e)).collect();
        ok_json(json!({"effects": effects, "failed_to_load": r.errors(), "format": FORMAT}))
    }

    #[tool(description = "The source of an effect file, to read or copy before writing a new one.")]
    async fn get_effect_source(&self, Parameters(a): Parameters<EffectArg>) -> ToolResult {
        self.sync_effect_dir();
        match self.find_effect(&a.effect) {
            Some(e) => ok_json(json!({"effect": Self::effect_json(&e), "code": e.source})),
            None => fail(format!("no effect {:?}; list_effects shows them", a.effect)),
        }
    }

    #[tool(description = "Create a script-driven effect as a shader file (GLSL ShaderToy-style mainImage, or WGSL main_image) in the project's effects/ folder (default) or the person's library. It becomes node kind fx.<stem> right away. Returns compile errors with file line numbers if any.")]
    async fn create_effect(&self, Parameters(a): Parameters<CreateEffectArg>) -> ToolResult {
        self.sync_effect_dir();
        let scope = match a.scope.as_deref().unwrap_or("project") {
            "project" => Origin::Project,
            "library" => Origin::Library,
            o => return fail(format!("scope {o:?} is invalid; use \"project\" or \"library\"")),
        };
        let stem = fx::stem_from_name(&a.name);
        if let Some(e) = self.find_effect(&stem).filter(|e| e.origin == scope) {
            return fail(format!("{} already exists ({}); use update_effect to change it", e.kind, e.location()));
        }
        let code = a.code.unwrap_or_else(|| fx::template(&a.name));
        self.write_effect(&stem, &code, scope)
    }

    #[tool(description = "Replace the code of a project or library effect file (built-ins are read-only: create a copy with create_effect). Nodes using it re-render. Returns compile errors with file line numbers if any.")]
    async fn update_effect(&self, Parameters(a): Parameters<UpdateEffectArg>) -> ToolResult {
        self.sync_effect_dir();
        let Some(e) = self.find_effect(&a.effect) else {
            return fail(format!("no effect {:?}; create it with create_effect", a.effect));
        };
        if e.origin == Origin::BuiltIn {
            return fail(format!("{} is built in and read-only; copy it with create_effect (get_effect_source gives its code)", e.kind));
        }
        self.write_effect(&e.stem, &a.code, e.origin)
    }

    #[tool(description = "Re-read every effect file (after editing them outside Kompy). Returns the effect kinds and files that failed to load.")]
    async fn reload_effects(&self) -> ToolResult {
        self.sync_effect_dir();
        fx::registry().reload();
        if let Err(e) = self.refresh_catalog() {
            return fail(e);
        }
        let r = fx::registry();
        ok_json(json!({"effects": r.effects().iter().map(|e| e.kind.clone()).collect::<Vec<_>>(), "failed_to_load": r.errors()}))
    }
}
