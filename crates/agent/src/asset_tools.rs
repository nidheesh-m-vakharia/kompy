//! Bringing files into the project: copy a file the agent may read, or write
//! generated text (an SVG, a shader, a data file) straight into the project
//! folder. A child of `server`; merged into its router.

use std::path::{Path, PathBuf};

use kompy_core::policy::PathPolicy;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, fail, ok_json};

/// Extensions `content` may be written as (text assets an agent generates).
const TEXT_ASSETS: &[&str] = &["svg", "glsl", "wgsl", "json", "txt", "csv", "md", "srt", "vtt", "css", "xml"];
const MAX_CONTENT: usize = 8 * 1024 * 1024;

#[derive(Deserialize, JsonSchema)]
pub struct ImportFileArg {
    /// A file to copy in: inside the project, or a path the person approved.
    #[serde(default)]
    pub path: Option<String>,
    /// Text to write instead of copying (an SVG, GLSL/WGSL effect, JSON...).
    #[serde(default)]
    pub content: Option<String>,
    /// Where it goes, relative to the project folder (default
    /// "assets/<file name>" for a copy; required with `content`).
    #[serde(default)]
    pub dest: Option<String>,
    /// Replace an existing file at `dest` (default false).
    #[serde(default)]
    pub overwrite: bool,
}

/// `dest` as a path inside the project folder, or why not.
fn inside(policy: &PathPolicy, dir: &Path, dest: &str) -> Result<PathBuf, String> {
    match policy.check(dest) {
        Ok(rel) if rel.is_relative() && !rel.as_os_str().is_empty() => Ok(dir.join(rel)),
        _ => Err(format!("dest {dest:?} must be a file path inside the project folder ({}), e.g. \"assets/logo.svg\"", dir.display())),
    }
}

#[tool_router(router = asset_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Bring a file into the project folder so nodes can use it: copy `path` (inside the project or an approved path) to `dest` (default assets/<name>), or write generated text `content` (svg, glsl, wgsl, json, txt, csv, md, srt, vtt, css, xml) to `dest`. Returns the project-relative path to put in a file param.")]
    async fn import_file(&self, Parameters(a): Parameters<ImportFileArg>) -> ToolResult {
        let Some(dir) = self.session.lock().dir().map(Path::to_path_buf) else {
            return fail("this project is not saved yet, so it has no folder to import into; call save_project with a folder first");
        };
        let policy = PathPolicy::new(Some(&dir));
        let dir = kompy_core::policy::normalize(&dir);
        let (bytes, dest) = match (a.path, a.content) {
            (Some(_), Some(_)) | (None, None) => return fail("pass either path (a file to copy) or content (text to write), not both"),
            (None, Some(content)) => {
                let Some(dest) = a.dest else { return fail("content needs a dest, e.g. \"assets/sticker.svg\"") };
                let ext = Path::new(&dest).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if !TEXT_ASSETS.contains(&ext.as_str()) {
                    return fail(format!("content can be written as {} files; copy binary files with path instead", TEXT_ASSETS.join(", ")));
                }
                if content.len() > MAX_CONTENT {
                    return fail(format!("content is {} bytes; the limit is {MAX_CONTENT}", content.len()));
                }
                (content.into_bytes(), dest)
            }
            (Some(path), None) => {
                let src = match policy.check(&path) {
                    Ok(p) if p.is_relative() => dir.join(p),
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                if !src.is_file() {
                    return fail(format!("{} is not a file", src.display()));
                }
                let name = src.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
                let dest = a.dest.unwrap_or_else(|| format!("assets/{name}"));
                match std::fs::read(&src) {
                    Ok(b) => (b, dest),
                    Err(e) => return fail(format!("reading {}: {e}", src.display())),
                }
            }
        };
        let target = match inside(&policy, &dir, &dest) {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        if target.exists() && !a.overwrite {
            return fail(format!("{dest} already exists; pass overwrite: true to replace it, or pick another dest"));
        }
        if let Some(parent) = target.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            return fail(format!("creating {}: {e}", parent.display()));
        }
        if let Err(e) = std::fs::write(&target, &bytes) {
            return fail(format!("writing {}: {e}", target.display()));
        }
        let rel = target.strip_prefix(&dir).unwrap_or(&target).to_string_lossy().replace('\\', "/");
        ok_json(json!({"path": rel, "bytes": bytes.len()}))
    }
}
