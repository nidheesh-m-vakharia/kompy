//! Collaboration tools: markers on one clock, comments, versions (A/B).
//! A child module of `server` so it can use the server's command path.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use super::{KompyServer, ToolResult, client_name, fail, ok_json};
use kompy_core::{Command, versions};

#[derive(Deserialize, JsonSchema)]
pub struct MoveMarkerArg {
    /// Marker name, e.g. "doc_lands"; created if it does not exist.
    pub name: String,
    /// Target time as a frame number...
    pub frame: Option<i64>,
    /// ...or in seconds...
    pub seconds: Option<f64>,
    /// ...or as a bar and beat (1-based, beat may be fractional), at the project tempo.
    pub bar: Option<i64>,
    pub beat: Option<f64>,
    pub note: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AttachArg {
    pub node: String,
    pub param: String,
    /// Frame of the keyframe to attach.
    pub frame: i64,
    /// Marker to attach to; omit to detach.
    pub marker: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ListCommentsArg {
    /// Only comments not yet resolved (default true).
    pub unresolved_only: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AddCommentArg {
    pub frame: i64,
    /// Node (id or name) the comment is about.
    pub node: Option<String>,
    pub text: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct CommentIdArg {
    pub id: String,
    /// Reply text (reply_comment) or a note added when resolving.
    pub text: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct VersionArg {
    /// Letters, digits, '_' or '-', e.g. "music-b".
    pub name: String,
    pub note: Option<String>,
}

impl KompyServer {
    fn project_dir(&self) -> Result<std::path::PathBuf, String> {
        self.session
            .lock()
            .dir()
            .map(|d| d.to_path_buf())
            .ok_or_else(|| "the project has no folder yet; save it first (save_project)".to_string())
    }
}

#[tool_router(router = collab_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Move (or create) a named marker. Give the time as frame, seconds, or bar+beat at the project tempo. Keyframes attached to the marker move with it in the same undo step.")]
    async fn move_marker(&self, Parameters(a): Parameters<MoveMarkerArg>, peer: Peer<RoleServer>) -> ToolResult {
        let settings = self.session.lock().project().settings.clone();
        let frame = match (a.frame, a.seconds, a.bar) {
            (Some(f), None, None) => f,
            (None, Some(s), None) => settings.frame_at_seconds(s).round() as i64,
            (None, None, Some(bar)) => settings.frame_at_bar_beat(bar, a.beat.unwrap_or(1.0)).round() as i64,
            _ => return fail("give exactly one of frame, seconds, or bar (with optional beat)"),
        };
        self.apply(Command::SetMarker { name: a.name, frame, note: a.note }, &peer)
    }

    #[tool(description = "Attach a keyframe to a marker (the key moves onto the marker and follows it from then on), or detach it by omitting marker.")]
    async fn attach_keyframe(&self, Parameters(a): Parameters<AttachArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::AttachKeyframe { node: a.node, param: a.param, frame: a.frame, marker: a.marker }, &peer)
    }

    #[tool(description = "List the person's review comments, each pinned to a frame (with seconds and bars/beats) and optionally a node, with replies. Unresolved only by default: treat them as notes to act on.")]
    async fn list_comments(&self, Parameters(a): Parameters<ListCommentsArg>) -> ToolResult {
        let s = self.session.lock();
        let p = s.project();
        let only_open = a.unresolved_only.unwrap_or(true);
        let comments: Vec<_> = p
            .comments
            .iter()
            .filter(|c| !only_open || !c.resolved)
            .map(|c| {
                let (bar, beat, _) = p.settings.bars_beats(c.frame as f64);
                json!({
                    "id": c.id, "frame": c.frame, "seconds": p.settings.seconds(c.frame as f64),
                    "bar": bar, "beat": beat,
                    "node": c.node, "node_name": c.node.as_ref().and_then(|n| p.nodes.get(n)).map(|n| n.name.clone()),
                    "author": c.author, "text": c.text, "resolved": c.resolved, "replies": c.replies,
                })
            })
            .collect();
        ok_json(json!({ "comments": comments }))
    }

    #[tool(description = "Pin a comment to a frame and optionally a node (e.g. to explain a change or ask the person).")]
    async fn add_comment(&self, Parameters(a): Parameters<AddCommentArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply(Command::AddComment { id: None, frame: a.frame, node: a.node, text: a.text, author: String::new() }, &peer)
    }

    #[tool(description = "Reply to a comment.")]
    async fn reply_comment(&self, Parameters(a): Parameters<CommentIdArg>, peer: Peer<RoleServer>) -> ToolResult {
        let Some(text) = a.text else { return fail("reply_comment needs text") };
        self.apply(Command::ReplyComment { id: a.id, text, author: String::new() }, &peer)
    }

    #[tool(description = "Mark a comment resolved once you have addressed it; optional text is added as a reply saying what you changed.")]
    async fn resolve_comment(&self, Parameters(a): Parameters<CommentIdArg>, peer: Peer<RoleServer>) -> ToolResult {
        let mut commands = Vec::new();
        if let Some(text) = a.text {
            commands.push(Command::ReplyComment { id: a.id.clone(), text, author: String::new() });
        }
        commands.push(Command::ResolveComment { id: a.id, resolved: true });
        self.apply(Command::Batch { commands }, &peer)
    }

    #[tool(description = "Save the current project as a named version (A/B), e.g. before trying an alternative.")]
    async fn save_version(&self, Parameters(a): Parameters<VersionArg>, peer: Peer<RoleServer>) -> ToolResult {
        let dir = match self.project_dir() {
            Ok(d) => d,
            Err(e) => return fail(e),
        };
        let project = self.session.lock().project().clone();
        let note = a.note.unwrap_or_else(|| format!("saved by {}", client_name(&peer)));
        match versions::save(&dir, &a.name, &note, &project) {
            Ok(_) => ok_json(json!({ "saved": a.name, "nodes": project.nodes.len() })),
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(description = "List saved versions, newest first, with notes and how each differs from the current project.")]
    async fn list_versions(&self) -> ToolResult {
        let dir = match self.project_dir() {
            Ok(d) => d,
            Err(e) => return fail(e),
        };
        let current = self.session.lock().project().clone();
        let list = match versions::list(&dir) {
            Ok(l) => l,
            Err(e) => return fail(e.to_string()),
        };
        let out: Vec<_> = list
            .into_iter()
            .map(|v| {
                let diff = versions::load(&dir, &v.name).map(|full| versions::diff(&current, &full.project)).ok();
                json!({ "name": v.name, "note": v.note, "saved_at": v.saved_at, "nodes": v.nodes, "diff_from_current": diff })
            })
            .collect();
        ok_json(json!({ "versions": out }))
    }

    #[tool(description = "Restore a saved version, replacing the current project as one undoable edit (locked nodes must not differ).")]
    async fn restore_version(&self, Parameters(a): Parameters<VersionArg>, peer: Peer<RoleServer>) -> ToolResult {
        let dir = match self.project_dir() {
            Ok(d) => d,
            Err(e) => return fail(e),
        };
        match versions::load(&dir, &a.name) {
            Ok(v) => self.apply(Command::ReplaceProject { label: format!("Restore version {}", a.name), project: Box::new(v.project) }, &peer),
            Err(e) => fail(e.to_string()),
        }
    }
}
