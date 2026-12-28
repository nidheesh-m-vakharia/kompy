//! OpenTimelineIO exchange: import a cut from an editing app as a stack, or
//! export a stack for one (see `kompy_core::otio`). A child of `server`.

use std::path::Path;

use kompy_core::policy::PathPolicy;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, fail, ok_json};

#[derive(Deserialize, JsonSchema)]
pub struct ImportTimelineArg {
    /// The .otio file: inside the project folder, or a path the person approved.
    pub file: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct ExportTimelineArg {
    /// The stack to export (id or name).
    pub stack: String,
    /// Output .otio path, relative to the project folder (or approved).
    pub output: String,
}

#[tool_router(router = timeline_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Import an OpenTimelineIO (.otio) cut from an editing app (Resolve, Premiere, Final Cut via OTIO) as a new stack: clips become strips of media nodes (higher video tracks in front), dissolves become fades, speed changes become strip speed, markers become project markers, audio tracks become audio clips. One undo step. The result lists anything that could not be carried over; media must be inside the project or an approved path.")]
    async fn import_timeline(&self, Parameters(a): Parameters<ImportTimelineArg>, peer: Peer<RoleServer>) -> ToolResult {
        let dir = self.session.lock().dir().map(Path::to_path_buf);
        let path = match PathPolicy::new(dir.as_deref()).check(&a.file) {
            Ok(p) if p.is_relative() => dir.as_deref().map_or(p.clone(), |d| d.join(&p)),
            Ok(p) => p,
            Err(e) => return fail(e.to_string()),
        };
        let doc: serde_json::Value = match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
            Ok(d) => d,
            Err(e) => return fail(format!("reading {}: {e}", path.display())),
        };
        let imported = {
            let s = self.session.lock();
            kompy_core::otio::import(s.project(), &doc, path.parent(), dir.as_deref())
        };
        let imported = match imported {
            Ok(i) => i,
            Err(e) => return fail(e),
        };
        let r = self.apply_cmd(imported.command, &peer)?;
        if r.is_error == Some(true) {
            return Ok(r);
        }
        ok_json(json!({"ok": true, "stack": imported.stack, "not_imported": imported.report}))
    }

    #[tool(description = "Export a stack as an OpenTimelineIO (.otio) timeline for an editing app: strips as clips on non-overlapping video tracks (fade-ins over the previous clip as dissolves, speed as LinearTimeWarp), the project's audio clips as audio tracks, markers on the timeline. Strips that play Kompy content rather than a media file are written as missing media and listed: render them to files first. The result lists anything left out.")]
    async fn export_timeline(&self, Parameters(a): Parameters<ExportTimelineArg>) -> ToolResult {
        let dir = self.session.lock().dir().map(Path::to_path_buf);
        let out = match PathPolicy::new(dir.as_deref()).check(&a.output) {
            Ok(p) if p.is_relative() => dir.as_deref().map_or(p.clone(), |d| d.join(&p)),
            Ok(p) => p,
            Err(e) => return fail(e.to_string()),
        };
        if out.extension().and_then(|e| e.to_str()) != Some("otio") {
            return fail(format!("output {:?} must end in .otio", a.output));
        }
        let exported = {
            let s = self.session.lock();
            kompy_core::otio::export(s.project(), &a.stack, dir.as_deref())
        };
        let exported = match exported {
            Ok(e) => e,
            Err(e) => return fail(e),
        };
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&out, serde_json::to_string_pretty(&exported.doc).unwrap()) {
            return fail(format!("writing {}: {e}", out.display()));
        }
        ok_json(json!({"ok": true, "output": out.display().to_string(), "not_exported": exported.report}))
    }
}
