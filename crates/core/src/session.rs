//! The command bus: one `Session` owns the project, applies every command,
//! keeps undo history and notifies subscribers.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use parking_lot::Mutex;
use serde::Serialize;

use crate::command::{Applied, Command, CommandError, apply};
use crate::file::{self, FileError};
use crate::model::{Node, NodeId, Project};
use crate::spec::Catalog;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "name", rename_all = "lowercase")]
pub enum Actor {
    User,
    Agent(String),
}

impl Actor {
    pub fn is_agent(&self) -> bool {
        matches!(self, Actor::Agent(_))
    }
}

/// The state of the nodes and settings an entry touched, before or after it.
#[derive(Clone, Debug, Default)]
struct Changes {
    nodes: Vec<(NodeId, Option<Node>)>,
    /// Every non-node part of the project (settings, markers and any later
    /// project-level data), when it changed.
    meta: Option<Project>,
}

impl Changes {
    fn restore(&self, project: &mut Project) {
        for (id, node) in &self.nodes {
            match node {
                Some(n) => project.nodes.insert(id.clone(), n.clone()),
                None => project.nodes.remove(id),
            };
        }
        if let Some(meta) = &self.meta {
            let nodes = std::mem::take(&mut project.nodes);
            *project = Project { nodes, ..meta.clone() };
        }
    }

    fn touched(&self) -> Vec<NodeId> {
        self.nodes.iter().map(|(id, _)| id.clone()).collect()
    }
}

#[derive(Clone, Debug)]
struct Entry {
    actor: Actor,
    label: String,
    merge_key: Option<String>,
    before: Changes,
    after: Changes,
}

/// A history entry as shown to the UI and agents.
#[derive(Clone, Debug, Serialize)]
pub struct HistoryItem {
    pub actor: Actor,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Edit,
    Undo,
    Redo,
    Load,
}

/// Broadcast after every change.
#[derive(Clone, Debug)]
pub struct Event {
    pub revision: u64,
    pub kind: EventKind,
    pub actor: Actor,
    pub label: String,
    /// Nodes whose state changed (added, removed or edited).
    pub touched: Vec<NodeId>,
    pub settings_changed: bool,
}

pub struct Session {
    project: Project,
    catalog: Arc<Catalog>,
    dir: Option<PathBuf>,
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    revision: u64,
    saved_revision: u64,
    subscribers: Vec<Sender<Event>>,
}

pub type SharedSession = Arc<Mutex<Session>>;

/// Outcome of a successful `apply`.
#[derive(Debug, Clone)]
pub struct ApplyResult {
    pub revision: u64,
    pub created: Vec<NodeId>,
}

impl Session {
    pub fn new(catalog: Arc<Catalog>) -> Self {
        Self::with_project(catalog, Project::default(), None)
    }

    pub fn with_project(catalog: Arc<Catalog>, project: Project, dir: Option<PathBuf>) -> Self {
        Self {
            project,
            catalog,
            dir,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            saved_revision: 0,
            subscribers: Vec::new(),
        }
    }

    /// Opens a project folder, validating every node against the catalog.
    pub fn open(catalog: Arc<Catalog>, dir: &Path) -> Result<Self, FileError> {
        let project = file::load(dir)?;
        for node in project.nodes.values() {
            if catalog.get(&node.kind).is_none() {
                return Err(FileError::Invalid(format!(
                    "node {} has unknown kind {:?}; this build knows: {}",
                    node.id,
                    node.kind,
                    catalog.kind_names()
                )));
            }
        }
        Ok(Self::with_project(catalog, project, Some(dir.to_path_buf())))
    }

    pub fn into_shared(self) -> SharedSession {
        Arc::new(Mutex::new(self))
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn catalog(&self) -> &Arc<Catalog> {
        &self.catalog
    }

    /// Replaces the node kinds (effect files were added, edited or
    /// removed). Existing nodes are kept even if their kind is gone; edits
    /// to them then fail with a clear error.
    pub fn set_catalog(&mut self, catalog: Arc<Catalog>) {
        self.catalog = catalog;
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn subscribe(&mut self) -> Receiver<Event> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.subscribers.push(tx);
        rx
    }

    /// Applies a command as one undo step.
    pub fn apply(&mut self, cmd: Command, actor: Actor) -> Result<ApplyResult, CommandError> {
        self.apply_merging(cmd, actor, None)
    }

    /// Like `apply`, but consecutive commands with the same `merge_key` and
    /// actor fold into one undo step (one slider drag = one undo).
    pub fn apply_merging(
        &mut self,
        cmd: Command,
        actor: Actor,
        merge_key: Option<String>,
    ) -> Result<ApplyResult, CommandError> {
        let mut cmd = cmd;
        stamp_authors(&mut cmd, &actor);
        if actor.is_agent() && unlocks(&cmd) {
            return Err(CommandError(
                "only the person can unlock a node; ask them to unlock it in the app if it needs to change".into(),
            ));
        }
        let mut next = self.project.clone();
        let mut applied = Applied::default();
        apply(&mut next, &self.catalog, &cmd, &mut applied)?;
        check_locks(&self.project, &next)?;
        let (before, after) = diff(&self.project, &next);
        self.project = next;
        let label = cmd.label();
        let touched = after.touched();
        let settings_changed = after.meta.is_some();

        let merge = merge_key.is_some()
            && self.redo.is_empty()
            && self.undo.last().is_some_and(|e| e.merge_key == merge_key && e.actor == actor);
        if merge {
            let top = self.undo.last_mut().unwrap();
            // Keep the oldest "before" for each node; take the newest "after".
            for (id, node) in before.nodes {
                if !top.before.nodes.iter().any(|(i, _)| *i == id) {
                    top.before.nodes.push((id, node));
                }
            }
            if top.before.meta.is_none() {
                top.before.meta = before.meta;
            }
            for (id, node) in after.nodes {
                match top.after.nodes.iter_mut().find(|(i, _)| *i == id) {
                    Some(slot) => slot.1 = node,
                    None => top.after.nodes.push((id, node)),
                }
            }
            if after.meta.is_some() {
                top.after.meta = after.meta;
            }
        } else {
            self.undo.push(Entry { actor: actor.clone(), label: label.clone(), merge_key, before, after });
        }
        self.redo.clear();
        self.revision += 1;
        self.emit(EventKind::Edit, actor, label, touched, settings_changed);
        Ok(ApplyResult { revision: self.revision, created: applied.created })
    }

    /// Undoes the most recent step, whoever made it. Returns its label.
    pub fn undo(&mut self, actor: Actor) -> Option<String> {
        let entry = self.undo.pop()?;
        entry.before.restore(&mut self.project);
        let label = entry.label.clone();
        let touched = entry.before.touched();
        let settings = entry.before.meta.is_some();
        self.redo.push(entry);
        self.revision += 1;
        self.emit(EventKind::Undo, actor, label.clone(), touched, settings);
        Some(label)
    }

    pub fn redo(&mut self, actor: Actor) -> Option<String> {
        let entry = self.redo.pop()?;
        entry.after.restore(&mut self.project);
        let label = entry.label.clone();
        let touched = entry.after.touched();
        let settings = entry.after.meta.is_some();
        self.undo.push(entry);
        self.revision += 1;
        self.emit(EventKind::Redo, actor, label.clone(), touched, settings);
        Some(label)
    }

    /// Undo stack, oldest first.
    pub fn history(&self) -> Vec<HistoryItem> {
        self.undo.iter().map(|e| HistoryItem { actor: e.actor.clone(), label: e.label.clone() }).collect()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Nodes whose most recent change came from an agent (for UI badges).
    pub fn last_actor_of(&self, id: &str) -> Option<&Actor> {
        self.undo.iter().rev().find(|e| e.after.nodes.iter().any(|(i, _)| i == id)).map(|e| &e.actor)
    }

    /// Saves atomically to the session's folder, or to `dir` (which becomes
    /// the session's folder).
    pub fn save(&mut self, dir: Option<&Path>) -> Result<PathBuf, FileError> {
        let dir = match dir {
            Some(d) => d.to_path_buf(),
            None => self.dir.clone().ok_or_else(|| FileError::Invalid("project has no folder yet; pass one".into()))?,
        };
        file::save(&dir, &self.project)?;
        self.dir = Some(dir.clone());
        self.saved_revision = self.revision;
        Ok(dir)
    }

    /// Writes `project.autosave.json` if there are unsaved changes.
    pub fn autosave(&self) -> Result<bool, FileError> {
        match (&self.dir, self.is_dirty()) {
            (Some(dir), true) => file::autosave(dir, &self.project).map(|_| true),
            _ => Ok(false),
        }
    }

    fn emit(&mut self, kind: EventKind, actor: Actor, label: String, touched: Vec<NodeId>, settings_changed: bool) {
        let ev = Event { revision: self.revision, kind, actor, label, touched, settings_changed };
        self.subscribers.retain(|s| s.send(ev.clone()).is_ok());
    }
}

/// Before/after state of every node and the settings that differ.
// ---- collaboration: authorship and locks -----------------------------------

impl Actor {
    /// "user" or the agent's name, as recorded on comments.
    pub fn name(&self) -> String {
        match self {
            Actor::User => "user".into(),
            Actor::Agent(n) => n.clone(),
        }
    }
}

/// Comment authors come from who applies the command, never the payload.
fn stamp_authors(cmd: &mut Command, actor: &Actor) {
    match cmd {
        Command::AddComment { author, .. } | Command::ReplyComment { author, .. } => *author = actor.name(),
        Command::Batch { commands } => commands.iter_mut().for_each(|c| stamp_authors(c, actor)),
        _ => {}
    }
}

fn unlocks(cmd: &Command) -> bool {
    match cmd {
        Command::SetLock { locked: false, .. } => true,
        Command::Batch { commands } => commands.iter().any(unlocks),
        _ => false,
    }
}

/// A locked node may not change in any way except being unlocked.
fn check_locks(old: &Project, new: &Project) -> Result<(), CommandError> {
    for (id, n) in &old.nodes {
        if !n.locked {
            continue;
        }
        match new.nodes.get(id) {
            Some(m) if !m.locked || m == n => {}
            _ => {
                return Err(CommandError(format!(
                    "{id} ({}) is locked by the person, so it cannot be changed or deleted (connections into it count too); ask them to unlock it",
                    n.name
                )));
            }
        }
    }
    Ok(())
}

fn diff(old: &Project, new: &Project) -> (Changes, Changes) {
    let mut before = Changes::default();
    let mut after = Changes::default();
    for (id, n) in &old.nodes {
        match new.nodes.get(id) {
            Some(m) if m == n => {}
            other => {
                before.nodes.push((id.clone(), Some(n.clone())));
                after.nodes.push((id.clone(), other.cloned()));
            }
        }
    }
    for (id, m) in &new.nodes {
        if !old.nodes.contains_key(id) {
            before.nodes.push((id.clone(), None));
            after.nodes.push((id.clone(), Some(m.clone())));
        }
    }
    let (old_meta, new_meta) = (old.without_nodes(), new.without_nodes());
    if old_meta != new_meta {
        before.meta = Some(old_meta);
        after.meta = Some(new_meta);
    }
    (before, after)
}
