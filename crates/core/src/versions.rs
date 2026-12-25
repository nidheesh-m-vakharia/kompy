//! Named versions (A/B): snapshots of the whole project saved as
//! `versions/<name>.json` in the project folder. Restoring one is an
//! ordinary undoable edit (`Command::ReplaceProject`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::file::{FileError, write_atomic};
use crate::model::Project;

pub const VERSIONS_DIR: &str = "versions";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Version {
    pub name: String,
    #[serde(default)]
    pub note: String,
    /// Seconds since the Unix epoch.
    pub saved_at: u64,
    pub project: Project,
}

/// What a version holds, without the project.
#[derive(Clone, Debug, Serialize)]
pub struct VersionInfo {
    pub name: String,
    pub note: String,
    pub saved_at: u64,
    pub nodes: usize,
}

/// Nodes added, removed and changed going from `from` to `to`, plus whether
/// project-level data (settings, markers, comments) differs.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct VersionDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
    pub project_changed: bool,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn path_for(dir: &Path, name: &str) -> Result<PathBuf, FileError> {
    if !valid_name(name) {
        return Err(FileError::Invalid(format!(
            "version name {name:?} is invalid; use letters, digits, '_' or '-' (max 64), e.g. \"music-b\""
        )));
    }
    Ok(dir.join(VERSIONS_DIR).join(format!("{name}.json")))
}

/// Saves (or overwrites) a named version atomically.
pub fn save(dir: &Path, name: &str, note: &str, project: &Project) -> Result<PathBuf, FileError> {
    let path = path_for(dir, name)?;
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent).map_err(|source| FileError::Io { path: parent.to_path_buf(), source })?;
    let saved_at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let v = Version { name: name.into(), note: note.into(), saved_at, project: project.clone() };
    let mut text = serde_json::to_string_pretty(&v).expect("version serializes");
    text.push('\n');
    write_atomic(&path, text.as_bytes())?;
    Ok(path)
}

pub fn load(dir: &Path, name: &str) -> Result<Version, FileError> {
    let path = path_for(dir, name)?;
    let text = fs::read_to_string(&path).map_err(|source| {
        let names = list(dir).map(|l| l.into_iter().map(|v| v.name).collect::<Vec<_>>().join(", ")).unwrap_or_default();
        if source.kind() == std::io::ErrorKind::NotFound {
            FileError::Invalid(format!("no version named {name:?}; versions: {}", if names.is_empty() { "(none)".into() } else { names }))
        } else {
            FileError::Io { path: path.clone(), source }
        }
    })?;
    let mut raw: serde_json::Value = serde_json::from_str(&text).map_err(|source| FileError::Json { path: path.clone(), source })?;
    crate::file::migrate(&mut raw["project"])?;
    serde_json::from_value(raw).map_err(|source| FileError::Json { path, source })
}

/// Saved versions, newest first.
pub fn list(dir: &Path) -> Result<Vec<VersionInfo>, FileError> {
    let vdir = dir.join(VERSIONS_DIR);
    let Ok(entries) = fs::read_dir(&vdir) else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = p.file_stem().and_then(|s| s.to_str()) else { continue };
        if let Ok(v) = load(dir, name) {
            out.push(VersionInfo { name: v.name, note: v.note, saved_at: v.saved_at, nodes: v.project.nodes.len() });
        }
    }
    out.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then(a.name.cmp(&b.name)));
    Ok(out)
}

pub fn diff(from: &Project, to: &Project) -> VersionDiff {
    let mut d = VersionDiff::default();
    for (id, n) in &to.nodes {
        match from.nodes.get(id) {
            None => d.added.push(format!("{id} ({})", n.name)),
            Some(m) if m != n => d.changed.push(format!("{id} ({})", n.name)),
            _ => {}
        }
    }
    for (id, n) in &from.nodes {
        if !to.nodes.contains_key(id) {
            d.removed.push(format!("{id} ({})", n.name));
        }
    }
    d.project_changed = from.without_nodes() != to.without_nodes();
    d
}
