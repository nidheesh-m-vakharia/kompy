//! Viewer proxies: small copies of heavy footage (larger than 1080p) for
//! scrubbing. A proxy is a numbered JPEG sequence at most 1280 px on its
//! long edge, so any frame decodes on its own, with no ffmpeg process to
//! restart or keyframe to seek from. Stepping backward is as fast as
//! stepping forward.
//!
//! Proxies live in `<project>/.cache/proxies/<source>-<version>/`, keyed by
//! the source path and its size and modification time: editing the source
//! makes a new version, and the old one is removed when it builds. A build
//! writes into a `.partial` folder and renames it when ffmpeg succeeds, so a
//! folder with `proxy.json` is always complete. Builds run once per process
//! on background threads.
//!
//! Proxies hold the same code values as the decoder delivers (before any
//! color transfer), stored as full-range BT.601 JPEG so the decode needs no
//! guessing. Only the viewer uses them; exports and agent frames always read
//! the original.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::video::{VideoInfo, ffmpeg_bin};

/// Long edge of a proxy, in pixels.
pub const PROXY_EDGE: u32 = 1280;

/// Footage larger than 1080p gets a proxy.
pub fn wants_proxy(info: &VideoInfo) -> bool {
    info.width as u64 * info.height as u64 > 1920 * 1080
}

/// A finished proxy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proxy {
    #[serde(skip)]
    pub dir: PathBuf,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
}

impl Proxy {
    /// Frame `index` (0-based) as straight 8-bit RGBA code values.
    pub fn frame(&self, index: u64) -> Result<image::RgbaImage> {
        let path = self.dir.join(format!("{:06}.jpg", index + 1));
        Ok(image::open(&path).with_context(|| format!("reading proxy frame {}", path.display()))?.to_rgba8())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum ProxyState {
    /// The source does not need one, or no build was asked for.
    None,
    Building { frames_done: u64, frames_total: u64 },
    Ready { frames: u64, width: u32, height: u32 },
    Failed { error: String },
}

/// FNV-1a: stable across builds, so folder names survive toolchain updates.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// The folder for the current version of `source`, and the prefix every
/// version of it shares.
fn folder(project_dir: &Path, source: &Path) -> Option<(PathBuf, String)> {
    let meta = std::fs::metadata(source).ok()?;
    let mtime = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let prefix = format!("{:016x}", fnv(source.to_string_lossy().as_bytes()));
    let version = format!("{:016x}", fnv(format!("{}:{mtime}", meta.len()).as_bytes()));
    Some((project_dir.join(kompy_core::file::CACHE_DIR).join("proxies").join(format!("{prefix}-{version}")), prefix))
}

fn read_ready(dir: &Path) -> Option<Proxy> {
    let text = std::fs::read_to_string(dir.join("proxy.json")).ok()?;
    let mut p: Proxy = serde_json::from_str(&text).ok()?;
    p.dir = dir.to_path_buf();
    Some(p)
}

/// Builds running or failed in this process, by proxy folder.
fn builds() -> &'static Mutex<BTreeMap<PathBuf, ProxyState>> {
    static B: OnceLock<Mutex<BTreeMap<PathBuf, ProxyState>>> = OnceLock::new();
    B.get_or_init(Default::default)
}

fn partial(dir: &Path) -> PathBuf {
    dir.with_extension("partial")
}

/// Where the proxy for `source` stands, without starting anything.
pub fn state(project_dir: &Path, source: &Path) -> ProxyState {
    let Some((dir, _)) = folder(project_dir, source) else { return ProxyState::None };
    if let Some(p) = read_ready(&dir) {
        return ProxyState::Ready { frames: p.frames, width: p.width, height: p.height };
    }
    match builds().lock().unwrap().get(&dir) {
        Some(ProxyState::Building { frames_total, .. }) => {
            let done = std::fs::read_dir(partial(&dir)).map(|d| d.count() as u64).unwrap_or(0);
            ProxyState::Building { frames_done: done.min(*frames_total), frames_total: *frames_total }
        }
        Some(other) => other.clone(),
        None => ProxyState::None,
    }
}

/// The ready proxy for `source`, starting a build in the background when
/// there is none yet (or the source changed). Never blocks on a build.
pub fn ensure(project_dir: &Path, source: &Path, info: &VideoInfo) -> Option<Proxy> {
    let (dir, prefix) = folder(project_dir, source)?;
    if let Some(p) = read_ready(&dir) {
        return Some(p);
    }
    {
        let mut running = builds().lock().unwrap();
        if running.contains_key(&dir) {
            return None;
        }
        running.insert(dir.clone(), ProxyState::Building { frames_done: 0, frames_total: info.frames });
    }
    let (source, info, key) = (source.to_path_buf(), info.clone(), dir.clone());
    let spawned = std::thread::Builder::new().name("kompy-proxy".into()).spawn(move || {
        let result = build(&source, &info, &dir, &prefix);
        let mut running = builds().lock().unwrap();
        match result {
            Ok(()) => running.remove(&dir),
            Err(e) => running.insert(dir, ProxyState::Failed { error: format!("{e:#}") }),
        };
    });
    if spawned.is_err() {
        builds().lock().unwrap().remove(&key);
    }
    None
}

/// Proxy size: the source scaled to `PROXY_EDGE` on its long edge, even sides.
fn proxy_size(info: &VideoInfo) -> (u32, u32) {
    let k = PROXY_EDGE as f64 / info.width.max(info.height) as f64;
    let even = |v: u32| ((v as f64 * k / 2.0).round() as u32).max(1) * 2;
    (even(info.width), even(info.height))
}

fn build(source: &Path, info: &VideoInfo, dir: &Path, prefix: &str) -> Result<()> {
    let tmp = partial(dir);
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    let (w, h) = proxy_size(info);
    // Same code values as the decoder (full range, the file's own matrix),
    // stored as JFIF (full-range BT.601), which JPEG readers decode exactly.
    let vf = format!("scale={w}:{h}:in_range=auto:out_range=full:in_color_matrix=auto:out_color_matrix=bt601,format=yuvj420p");
    let status = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(source)
        .args(["-map", "0:v:0", "-an", "-vf", &vf, "-fps_mode", "passthrough", "-q:v", "3"])
        .arg(tmp.join("%06d.jpg"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("running {} (is FFmpeg installed?)", ffmpeg_bin()))?;
    if !status.status.success() {
        bail!("ffmpeg: {}", String::from_utf8_lossy(&status.stderr).trim());
    }
    let frames = std::fs::read_dir(&tmp)?.filter(|e| e.as_ref().is_ok_and(|e| e.path().extension().is_some_and(|x| x == "jpg"))).count() as u64;
    if frames == 0 {
        bail!("ffmpeg wrote no frames");
    }
    let meta = serde_json::to_string(&Proxy { dir: PathBuf::new(), frames, width: w, height: h })?;
    kompy_core::file::write_atomic(&tmp.join("proxy.json"), meta.as_bytes()).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    // Older versions of this source are stale: remove them before the new
    // one appears, so a ready proxy never has a stale sibling.
    if let Some(parent) = dir.parent() {
        for e in std::fs::read_dir(parent).into_iter().flatten().flatten() {
            let p = e.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
            if p != dir && p != tmp && name.starts_with(prefix) && !name.ends_with(".partial") {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    std::fs::rename(&tmp, dir).with_context(|| format!("moving the proxy into {}", dir.display()))?;
    Ok(())
}

/// Blocks until the proxy for `source` is ready or failed (tests, CLI).
pub fn wait(project_dir: &Path, source: &Path) -> ProxyState {
    loop {
        match state(project_dir, source) {
            ProxyState::Building { .. } => std::thread::sleep(std::time::Duration::from_millis(50)),
            s => return s,
        }
    }
}
