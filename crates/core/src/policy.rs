//! File access policy for agents: a path an agent gives must sit inside the
//! project folder or inside a path the person approved. Approvals live in
//! the user's config directory, never in the project, so a project file
//! cannot grant itself access.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Approvals {
    #[serde(default)]
    pub paths: Vec<PathBuf>,
}

/// `~/Library/Application Support/kompy/approved_paths.json` on macOS,
/// `$XDG_CONFIG_HOME/kompy/approved_paths.json` (or `~/.config/...`) elsewhere.
pub fn approvals_file() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"))
    };
    base.join("kompy").join("approved_paths.json")
}

impl Approvals {
    /// Reads approvals; a missing or unreadable file means none.
    pub fn load_from(file: &Path) -> Self {
        std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::load_from(&approvals_file())
    }

    /// Adds a path (file or folder) and saves. Called from the UI when the
    /// person approves access.
    pub fn approve(file: &Path, path: &Path) -> std::io::Result<()> {
        let mut a = Self::load_from(file);
        let p = normalize(path);
        if !a.paths.contains(&p) {
            a.paths.push(p);
        }
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        crate::file::write_atomic(file, serde_json::to_string_pretty(&a).unwrap().as_bytes())
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}

/// Absolute, `..`-free form of a path; resolves symlinks for the longest
/// existing prefix, so a not-yet-created output file still normalizes.
pub fn normalize(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut clean = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            other => clean.push(other),
        }
    }
    // Canonicalize the deepest existing ancestor, then re-append the rest.
    let mut existing = clean.clone();
    let mut rest = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(n) => rest.push(n.to_os_string()),
            None => break,
        }
        if !existing.pop() {
            break;
        }
    }
    let mut out = std::fs::canonicalize(&existing).unwrap_or(existing);
    for n in rest.into_iter().rev() {
        out.push(n);
    }
    out
}

pub struct PathPolicy {
    pub project_dir: Option<PathBuf>,
    pub approvals: Approvals,
    pub approvals_file: PathBuf,
}

impl PathPolicy {
    pub fn new(project_dir: Option<&Path>) -> Self {
        let file = approvals_file();
        Self { project_dir: project_dir.map(normalize), approvals: Approvals::load_from(&file), approvals_file: file }
    }

    /// Checks a path an agent supplied (relative paths are relative to the
    /// project folder). Returns the form to store: relative to the project
    /// when inside it, absolute otherwise.
    pub fn check(&self, path: &str) -> Result<PathBuf, String> {
        if path.is_empty() {
            return Ok(PathBuf::new());
        }
        let p = Path::new(path);
        let resolved = match (&self.project_dir, p.is_absolute()) {
            (Some(dir), false) => normalize(&dir.join(p)),
            _ => normalize(p),
        };
        if let Some(dir) = &self.project_dir
            && let Ok(rel) = resolved.strip_prefix(dir)
        {
            return Ok(rel.to_path_buf());
        }
        if self.approvals.paths.iter().any(|a| resolved.starts_with(normalize(a))) {
            return Ok(resolved);
        }
        let inside = match &self.project_dir {
            Some(d) => format!("the project folder ({})", d.display()),
            None => "the project folder (this project is not saved yet, so it has none)".into(),
        };
        Err(format!(
            "access to {} is not allowed: agents may only use files inside {inside} or paths the person has approved. \
             Ask the person to approve this path in Kompy, or to add it to {}; alternatively copy the file into the project folder.",
            resolved.display(),
            self.approvals_file.display()
        ))
    }
}
