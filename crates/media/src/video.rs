//! Video decode through an `ffmpeg` child process.
//!
//! Frames stream as raw `rgba64le` over a pipe (no temp files). Sequential
//! reads are cheap; a jump backwards or far forwards restarts ffmpeg with an
//! input seek near the target. Recently decoded frames are kept in a small
//! cache so scrubbing back and forth over a few frames does not re-decode.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::still::Pixels;

/// The ffmpeg binary: `KOMPY_FFMPEG`, else `ffmpeg` on PATH.
pub fn ffmpeg_bin() -> String {
    std::env::var("KOMPY_FFMPEG").unwrap_or_else(|_| "ffmpeg".into())
}

/// The ffprobe binary: `KOMPY_FFPROBE`, else `ffprobe` on PATH.
pub fn ffprobe_bin() -> String {
    std::env::var("KOMPY_FFPROBE").unwrap_or_else(|_| "ffprobe".into())
}

/// File extensions Kompy treats as video.
pub const VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mpg", "mpeg", "ts"];

pub fn is_video(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Stream facts from ffprobe. `width`/`height` are after rotation (ffmpeg
/// auto-rotates when decoding).
#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Frame rate as a rational (num, den).
    pub fps: (i64, i64),
    /// Number of frames (from the container, or duration * fps).
    pub frames: u64,
    pub duration: f64,
    pub rotation: i32,
    pub has_audio: bool,
    /// Color transfer tag, if the file has one (e.g. "bt709", "smpte2084").
    pub transfer: Option<String>,
    /// Color primaries tag (e.g. "bt709", "bt2020").
    pub primaries: Option<String>,
    /// Container and stream metadata values, lowercased: where cameras name
    /// their log format (e.g. "s-log3-cine").
    pub color_tags: Vec<String>,
}

impl VideoInfo {
    /// The stream's color space, from its tags.
    pub fn color(&self) -> kompy_core::color::Detected {
        kompy_core::color::ColorSpace::detect_video(self.primaries.as_deref(), self.transfer.as_deref(), &self.color_tags)
    }

    pub fn fps_f64(&self) -> f64 {
        self.fps.0 as f64 / self.fps.1.max(1) as f64
    }
}

fn parse_rational(s: &str) -> Option<(i64, i64)> {
    let (a, b) = s.split_once('/')?;
    let (a, b) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}

pub fn probe(path: &Path) -> Result<VideoInfo> {
    let out = Command::new(ffprobe_bin())
        .args(["-v", "error", "-print_format", "json", "-show_streams", "-show_format"])
        .arg(path)
        .output()
        .with_context(|| format!("running {} (is FFmpeg installed?)", ffprobe_bin()))?;
    if !out.status.success() {
        bail!("ffprobe could not read {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).context("parsing ffprobe output")?;
    let streams = json["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64() != Some(1))
        .ok_or_else(|| anyhow!("{} has no video stream", path.display()))?;
    let has_audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let w = video["width"].as_u64().unwrap_or(0) as u32;
    let h = video["height"].as_u64().unwrap_or(0) as u32;
    let fps = video["avg_frame_rate"]
        .as_str()
        .and_then(parse_rational)
        .or_else(|| video["r_frame_rate"].as_str().and_then(parse_rational))
        .unwrap_or((30, 1));
    let duration = video["duration"]
        .as_str()
        .or_else(|| json["format"]["duration"].as_str())
        .and_then(|d| d.parse::<f64>().ok())
        .unwrap_or(0.0);
    let frames = video["nb_frames"]
        .as_str()
        .and_then(|n| n.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| (duration * fps.0 as f64 / fps.1 as f64).round().max(1.0) as u64);
    let mut rotation = video["tags"]["rotate"].as_str().and_then(|r| r.parse::<i32>().ok()).unwrap_or(0);
    if let Some(side) = video["side_data_list"].as_array() {
        for sd in side {
            if let Some(r) = sd["rotation"].as_i64() {
                rotation = r as i32;
            }
        }
    }
    let quarter = rotation.rem_euclid(180) == 90;
    Ok(VideoInfo {
        width: if quarter { h } else { w },
        height: if quarter { w } else { h },
        fps,
        frames,
        duration,
        rotation,
        has_audio,
        transfer: video["color_transfer"].as_str().map(String::from),
        primaries: video["color_primaries"].as_str().map(String::from),
        color_tags: [&video["tags"], &json["format"]["tags"]]
            .iter()
            .filter_map(|t| t.as_object())
            .flat_map(|o| o.values().filter_map(|v| v.as_str().map(str::to_lowercase)))
            .collect(),
    })
}

/// One decoded frame: straight RGBA, 16 bits per channel little-endian, in
/// the file's encoding. Kept as bytes so it uploads to an Rgba16Unorm texture
/// without any CPU conversion.
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

impl RawFrame {
    /// Values as 0..1 floats (tests and CPU consumers).
    pub fn to_pixels(&self) -> Pixels {
        let data = self.bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.0).collect();
        Pixels { width: self.width, height: self.height, data }
    }
}

/// A running ffmpeg with a reader thread that decodes ahead into a small
/// queue, so decoding overlaps with rendering.
struct Process {
    child: Child,
    frames: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>,
    /// Index of the next frame the queue will deliver.
    next: u64,
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Decodes frames of one video file by index.
pub struct VideoDecoder {
    path: PathBuf,
    pub info: VideoInfo,
    process: Option<Process>,
    cache: VecDeque<(u64, std::sync::Arc<RawFrame>)>,
    cache_cap: usize,
    hwaccel: bool,
    /// How many times ffmpeg was started (each seek outside the decode-ahead).
    spawns: u64,
}

/// Restart ffmpeg instead of reading forward when the target is further
/// ahead than this many frames.
const MAX_SKIP: u64 = 48;

/// Decoded frames kept per video, by memory: stepping backward re-decodes
/// a run of frames before the target into this cache, so the next steps
/// back are cache hits instead of one ffmpeg restart each.
const CACHE_BYTES: usize = 384 << 20;

impl VideoDecoder {
    pub fn open(path: &Path) -> Result<Self> {
        let info = probe(path)?;
        if info.width == 0 || info.height == 0 {
            bail!("{} reports a {}x{} video stream", path.display(), info.width, info.height);
        }
        let frame_bytes = (info.width as usize * info.height as usize * 8).max(1);
        let cache_cap = (CACHE_BYTES / frame_bytes).clamp(8, 48);
        Ok(Self { path: path.to_path_buf(), info, process: None, cache: VecDeque::new(), cache_cap, hwaccel: cfg!(target_os = "macos"), spawns: 0 })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How many times ffmpeg was started so far.
    pub fn spawns(&self) -> u64 {
        self.spawns
    }

    /// Straight RGBA in the file's encoding (not linearized), values 0..1.
    pub fn frame(&mut self, index: u64) -> Result<Pixels> {
        Ok(self.frame_raw(index)?.to_pixels())
    }

    /// The decoded frame as raw 16-bit RGBA bytes (cached).
    pub fn frame_raw(&mut self, index: u64) -> Result<std::sync::Arc<RawFrame>> {
        let index = index.min(self.info.frames.saturating_sub(1));
        if let Some(i) = self.cache.iter().position(|(n, _)| *n == index) {
            let entry = self.cache.remove(i).unwrap();
            let px = entry.1.clone();
            self.cache.push_back(entry);
            return Ok(px);
        }
        let px = match self.read(index) {
            Ok(p) => p,
            // Hardware decode can fail on some streams: retry in software.
            Err(_) if self.hwaccel => {
                self.hwaccel = false;
                self.process = None;
                self.read(index)?
            }
            Err(e) => return Err(e),
        };
        let px = std::sync::Arc::new(px);
        self.cache.push_back((index, px.clone()));
        while self.cache.len() > self.cache_cap {
            self.cache.pop_front();
        }
        Ok(px)
    }

    fn read(&mut self, index: u64) -> Result<RawFrame> {
        let backward = self.process.as_ref().is_some_and(|p| index < p.next);
        let restart = match &self.process {
            Some(p) => backward || index > p.next + MAX_SKIP,
            None => true,
        };
        // Going backward, start a run of frames early and keep them: the
        // following steps back are then cache hits.
        let keep_from = if backward { index.saturating_sub(self.cache_cap as u64 - 1) } else { index };
        if restart {
            self.process = Some(self.spawn(keep_from)?);
            self.spawns += 1;
        }
        let (w, h) = (self.info.width, self.info.height);
        loop {
            let p = self.process.as_mut().unwrap();
            let frame = match p.frames.recv() {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(e)) => {
                    self.process = None;
                    bail!(
                        "decoding frame {index} of {}: ffmpeg stopped early ({e}); the file may be shorter than its {} reported frames",
                        self.path.display(),
                        self.info.frames
                    );
                }
                Err(_) => {
                    self.process = None;
                    bail!("decoding frame {index} of {}: ffmpeg exited", self.path.display());
                }
            };
            let n = p.next;
            p.next += 1;
            if n == index {
                return Ok(RawFrame { width: w, height: h, bytes: frame });
            }
            if n >= keep_from && !self.cache.iter().any(|(c, _)| *c == n) {
                self.cache.push_back((n, std::sync::Arc::new(RawFrame { width: w, height: h, bytes: frame })));
                while self.cache.len() > self.cache_cap.saturating_sub(1) {
                    self.cache.pop_front();
                }
            }
        }
    }

    fn spawn(&self, index: u64) -> Result<Process> {
        // Seek a little before the target by time, then count frames from
        // the first one ffmpeg delivers. `-ss` before `-i` is frame-accurate
        // in current ffmpeg (it decodes from the keyframe and drops).
        let fps = self.info.fps_f64();
        let start = index;
        let t = start as f64 / fps;
        let mut cmd = Command::new(ffmpeg_bin());
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if self.hwaccel {
            cmd.args(["-hwaccel", "videotoolbox"]);
        }
        if start > 0 {
            // Half a frame early so rounding never skips the target.
            cmd.args(["-ss", &format!("{:.6}", (t - 0.5 / fps).max(0.0))]);
        }
        cmd.arg("-i").arg(&self.path);
        cmd.args([
            "-map",
            "0:v:0",
            "-an",
            "-vf",
            "scale=in_range=auto:out_range=full:in_color_matrix=auto,format=rgba64le",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-",
        ]);
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn().with_context(|| format!("running {} (is FFmpeg installed?)", ffmpeg_bin()))?;
        let mut stdout = child.stdout.take().unwrap();
        let frame_bytes = (self.info.width * self.info.height * 8) as usize;
        // Decode ahead a few frames; the bounded queue applies backpressure.
        let (tx, frames) = std::sync::mpsc::sync_channel(3);
        std::thread::Builder::new().name("kompy-decode".into()).spawn(move || {
            loop {
                let mut buf = vec![0u8; frame_bytes];
                let r = stdout.read_exact(&mut buf).map(|_| buf);
                let failed = r.is_err();
                if tx.send(r).is_err() || failed {
                    break;
                }
            }
        })?;
        Ok(Process { child, frames, next: start })
    }
}

/// The first and last frame numbers of the files matching a sequence
/// pattern (a full path), if any exist.
pub fn sequence_range(pattern: &Path) -> Option<(i64, i64)> {
    let name = pattern.file_name()?.to_str()?;
    let (prefix, suffix) = if let Some(i) = name.find('%') {
        let rest = &name[i + 1..];
        let d = rest.find('d')?;
        (&name[..i], &rest[d + 1..])
    } else {
        let i = name.find('#')?;
        let n = name[i..].chars().take_while(|c| *c == '#').count();
        (&name[..i], &name[i + n..])
    };
    let dir = pattern.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let frames = std::fs::read_dir(dir).ok()?.filter_map(|e| {
        let f = e.ok()?.file_name().into_string().ok()?;
        let digits = f.strip_prefix(prefix)?.strip_suffix(suffix)?;
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse::<i64>().ok())?
    });
    frames.fold(None, |r, n| Some(r.map_or((n, n), |(a, b): (i64, i64)| (a.min(n), b.max(n)))))
}

/// Expands an image-sequence pattern for one frame number. Supports printf
/// style (`shot.%04d.png`, `%d`) and hashes (`shot.####.exr`).
pub fn sequence_path(pattern: &str, frame: i64) -> Result<String> {
    if let Some(i) = pattern.find('%') {
        let rest = &pattern[i + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after = &rest[digits.len()..];
        if !after.starts_with('d') {
            bail!("sequence pattern {pattern:?}: expected %d or %0Nd");
        }
        let width: usize = digits.trim_start_matches('0').parse().unwrap_or(0);
        return Ok(format!("{}{:0width$}{}", &pattern[..i], frame, &after[1..], width = width));
    }
    if let Some(i) = pattern.find('#') {
        let n = pattern[i..].chars().take_while(|c| *c == '#').count();
        return Ok(format!("{}{:0n$}{}", &pattern[..i], frame, &pattern[i + n..], n = n));
    }
    bail!("sequence pattern {pattern:?} has no frame number; use shot.%04d.png or shot.####.png")
}
