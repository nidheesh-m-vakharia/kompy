//! Project folder IO: versioned project.json, migrations, atomic saves.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::model::{Project, SCHEMA_VERSION};

pub const PROJECT_FILE: &str = "project.json";
pub const AUTOSAVE_FILE: &str = "project.autosave.json";
/// Disposable caches live here; safe to delete at any time.
pub const CACHE_DIR: &str = ".cache";

#[derive(Debug, thiserror::Error)]
pub enum FileError {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: invalid JSON: {source}")]
    Json { path: PathBuf, source: serde_json::Error },
    #[error("{0}")]
    Invalid(String),
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> FileError + '_ {
    move |source| FileError::Io { path: path.to_path_buf(), source }
}

pub fn to_json(project: &Project) -> String {
    let mut s = serde_json::to_string_pretty(project).expect("project serializes");
    s.push('\n');
    s
}

pub fn from_json(text: &str, path: &Path) -> Result<Project, FileError> {
    let mut raw: serde_json::Value =
        serde_json::from_str(text).map_err(|source| FileError::Json { path: path.to_path_buf(), source })?;
    migrate(&mut raw)?;
    serde_json::from_value(raw).map_err(|source| FileError::Json { path: path.to_path_buf(), source })
}

/// Upgrades raw project JSON to `SCHEMA_VERSION`, one step at a time.
pub fn migrate(raw: &mut serde_json::Value) -> Result<(), FileError> {
    let version = raw.get("schema").and_then(|v| v.as_u64()).ok_or_else(|| {
        FileError::Invalid("project.json has no \"schema\" version number; is this a Kompy project?".into())
    })? as u32;
    if version > SCHEMA_VERSION {
        return Err(FileError::Invalid(format!(
            "project.json uses schema {version}, but this build reads up to {SCHEMA_VERSION}; update Kompy"
        )));
    }
    // Each step: `if version < N { migrate_to_N(raw); }`.
    if version < 2 {
        migrate_to_2(raw);
    }
    raw["schema"] = SCHEMA_VERSION.into();
    Ok(())
}

/// Schema 2 works in ACEScg: colors stored as linear Rec.709 are converted
/// so the project looks the same. Colors are the 4-number values of params
/// (static, keyframed, under an expression, and layout overrides) and the
/// style palette. Colors an expression computes cannot be converted. Media
/// nodes' `colorspace` param splits into `input_transfer` and `input_gamut`.
fn migrate_to_2(raw: &mut serde_json::Value) {
    use serde_json::Value as J;
    fn color(v: &mut J) {
        let Some(a) = v.as_array().filter(|a| a.len() == 4) else { return };
        let Some(c) = a.iter().map(J::as_f64).collect::<Option<Vec<f64>>>() else { return };
        let w = crate::color::rec709_to_working([c[0], c[1], c[2], c[3]]);
        *v = J::from(w.to_vec());
    }
    fn param(p: &mut J) {
        if let Some(keys) = p.get_mut("keys").and_then(J::as_array_mut) {
            keys.iter_mut().filter_map(|k| k.get_mut("value")).for_each(color);
        } else if let Some(base) = p.get_mut("base") {
            param(base);
        } else {
            color(p);
        }
    }
    // Old colorspace values: one transfer over Rec.709 primaries.
    fn split_colorspace(params: &mut serde_json::Map<String, J>) {
        let Some(old) = params.remove("colorspace") else { return };
        let transfer = match old.as_str() {
            Some("srgb") => "srgb",
            Some("bt709") => "rec709",
            Some("linear") => "linear",
            _ => return,
        };
        params.insert("input_transfer".into(), J::from(transfer));
        params.insert("input_gamut".into(), J::from("rec709"));
    }
    if let Some(nodes) = raw.get_mut("nodes").and_then(J::as_object_mut) {
        for node in nodes.values_mut() {
            let media = matches!(node.get("kind").and_then(J::as_str), Some("video" | "image" | "image_sequence"));
            if let Some(params) = node.get_mut("params").and_then(J::as_object_mut) {
                params.values_mut().for_each(param);
                if media {
                    split_colorspace(params);
                }
            }
            if media && let Some(layouts) = node.get_mut("overrides").and_then(J::as_object_mut) {
                layouts.values_mut().filter_map(J::as_object_mut).for_each(split_colorspace);
            }
            if let Some(layouts) = node.get_mut("overrides").and_then(J::as_object_mut) {
                layouts.values_mut().filter_map(J::as_object_mut).flat_map(|o| o.values_mut()).for_each(param);
            }
        }
    }
    if let Some(palette) = raw.pointer_mut("/style/palette").and_then(J::as_array_mut) {
        palette.iter_mut().for_each(color);
    }
}

pub fn load(dir: &Path) -> Result<Project, FileError> {
    let path = dir.join(PROJECT_FILE);
    let text = fs::read_to_string(&path).map_err(io(&path))?;
    from_json(&text, &path)
}

/// Returns the autosave if it is newer than project.json.
pub fn newer_autosave(dir: &Path) -> Option<PathBuf> {
    let auto = dir.join(AUTOSAVE_FILE);
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (modified(&auto), modified(&dir.join(PROJECT_FILE))) {
        (Some(a), Some(p)) if a > p => Some(auto),
        (Some(_), None) => Some(auto),
        _ => None,
    }
}

pub fn save(dir: &Path, project: &Project) -> Result<(), FileError> {
    fs::create_dir_all(dir).map_err(io(dir))?;
    write_atomic(&dir.join(PROJECT_FILE), to_json(project).as_bytes())?;
    let auto = dir.join(AUTOSAVE_FILE);
    if auto.exists() {
        fs::remove_file(&auto).map_err(io(&auto))?;
    }
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        write_atomic(&ignore, format!("{CACHE_DIR}/\n{AUTOSAVE_FILE}\n").as_bytes())?;
    }
    Ok(())
}

pub fn autosave(dir: &Path, project: &Project) -> Result<(), FileError> {
    write_atomic(&dir.join(AUTOSAVE_FILE), to_json(project).as_bytes())
}

/// Writes to a temp file in the same folder, fsyncs, renames over the target
/// and fsyncs the folder, so a crash leaves either the old or the new file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FileError> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{}.tmp", path.file_name().unwrap().to_string_lossy()));
    {
        let mut f = File::create(&tmp).map_err(io(&tmp))?;
        f.write_all(bytes).map_err(io(&tmp))?;
        f.sync_all().map_err(io(&tmp))?;
    }
    fs::rename(&tmp, path).map_err(io(path))?;
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// `path` relative to `dir` (with `..` steps if needed), for storing media
/// references. Falls back to the absolute path if they share no root.
pub fn relative_to(path: &Path, dir: &Path) -> PathBuf {
    let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (path, dir) = (canon(path), canon(dir));
    let a: Vec<_> = path.components().collect();
    let b: Vec<_> = dir.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if common == 0 {
        return path;
    }
    let mut out = PathBuf::new();
    for _ in common..b.len() {
        out.push("..");
    }
    for c in &a[common..] {
        out.push(c);
    }
    out
}
