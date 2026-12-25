//! Audio through ffmpeg: probe, decode, waveform peaks, the mixdown (with
//! music ducked under voice), one-step voice clean-up, and checks an agent
//! can act on (loudness, true peak, clipping, clicks, masking, silence,
//! transcript).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use kompy_core::{AudioClip, AudioRole, Project};
use serde::Serialize;

use crate::video::{ffmpeg_bin, ffprobe_bin};

/// Sample rate of mixes, playback buffers and analysis.
pub const MIX_RATE: u32 = 48_000;

pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "m4a", "aac", "flac", "ogg", "opus", "aif", "aiff", "caf"];

pub fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioInfo {
    pub duration: f64,
    pub sample_rate: u32,
    pub channels: u32,
}

/// The first audio stream of a file (audio or video).
pub fn probe(path: &Path) -> Result<AudioInfo> {
    let out = Command::new(ffprobe_bin())
        .args(["-v", "error", "-select_streams", "a:0", "-show_entries", "stream=sample_rate,channels:format=duration", "-of", "json"])
        .arg(path)
        .output()
        .with_context(|| format!("running {} (is FFmpeg installed?)", ffprobe_bin()))?;
    if !out.status.success() {
        bail!("{}: ffprobe failed: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let s = v["streams"].get(0).with_context(|| format!("{} has no audio stream", path.display()))?;
    let duration = v["format"]["duration"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0.0);
    Ok(AudioInfo {
        duration,
        sample_rate: s["sample_rate"].as_str().and_then(|r| r.parse().ok()).unwrap_or(MIX_RATE),
        channels: s["channels"].as_u64().unwrap_or(2) as u32,
    })
}

/// Decodes to interleaved f32 at `MIX_RATE` with `channels` channels.
pub fn decode(path: &Path, channels: u32) -> Result<Vec<f32>> {
    let out = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", &channels.to_string(), "-ar", &MIX_RATE.to_string(), "-"])
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("running {} (is FFmpeg installed?)", ffmpeg_bin()))?;
    if !out.status.success() {
        bail!("decoding {}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

/// Waveform peaks for drawing: (min, max) per bucket of `1/buckets_per_sec`
/// seconds, mono. Cached in `cache_dir` keyed by path, size and mtime.
pub fn peaks(path: &Path, buckets_per_sec: u32, cache_dir: Option<&Path>) -> Result<Vec<(f32, f32)>> {
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    let stamp = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (path, meta.len(), stamp, buckets_per_sec).hash(&mut h);
        format!("peaks-{:016x}.bin", h.finish())
    };
    if let Some(dir) = cache_dir
        && let Ok(bytes) = std::fs::read(dir.join(&key))
    {
        return Ok(bytes.chunks_exact(8).map(|b| (f32::from_le_bytes([b[0], b[1], b[2], b[3]]), f32::from_le_bytes([b[4], b[5], b[6], b[7]]))).collect());
    }
    let pcm = decode(path, 1)?;
    let per = (MIX_RATE / buckets_per_sec.max(1)).max(1) as usize;
    let out: Vec<(f32, f32)> = pcm
        .chunks(per)
        .map(|c| c.iter().fold((0.0f32, 0.0f32), |(lo, hi), s| (lo.min(*s), hi.max(*s))))
        .collect();
    if let Some(dir) = cache_dir {
        let _ = std::fs::create_dir_all(dir);
        let bytes: Vec<u8> = out.iter().flat_map(|(a, b)| a.to_le_bytes().into_iter().chain(b.to_le_bytes())).collect();
        let _ = std::fs::write(dir.join(&key), bytes);
    }
    Ok(out)
}

/// A clip resolved to seconds on the project clock.
#[derive(Clone, Debug)]
pub struct MixClip {
    pub name: String,
    pub role: AudioRole,
    pub path: PathBuf,
    /// Project time of the first played sample.
    pub start: f64,
    pub source_in: f64,
    pub source_out: f64,
    pub gain_db: f64,
    pub fade_in: f64,
    pub fade_out: f64,
}

impl MixClip {
    pub fn end(&self) -> f64 {
        self.start + (self.source_out - self.source_in)
    }
}

/// The project's audible clips, with paths resolved against `dir` and
/// lengths probed. Muted clips and clips whose marker is missing are left out.
pub fn plan(project: &Project, dir: Option<&Path>) -> Result<Vec<MixClip>> {
    let mut out = Vec::new();
    for c in project.audio.iter().filter(|c| !c.muted) {
        let Some(start) = c.start_seconds(project) else { continue };
        let path = resolve(dir, c);
        let info = probe(&path).with_context(|| format!("audio clip {}", c.name))?;
        let source_out = c.source_out.unwrap_or(info.duration).min(info.duration);
        if source_out <= c.source_in {
            continue;
        }
        out.push(MixClip {
            name: c.name.clone(),
            role: c.role,
            path,
            start,
            source_in: c.source_in,
            source_out,
            gain_db: c.gain_db,
            fade_in: c.fade_in,
            fade_out: c.fade_out,
        });
    }
    Ok(out)
}

pub fn resolve(dir: Option<&Path>, c: &AudioClip) -> PathBuf {
    let p = Path::new(&c.file);
    match dir {
        Some(d) if p.is_relative() => d.join(p),
        _ => p.to_path_buf(),
    }
}

/// Ducking: music is compressed by the voice bus. A low threshold catches
/// speech, 4:1 brings music down about 8-10 dB under a phrase, a 20 ms
/// attack keeps the first syllable clear, and a slow 600 ms release lets the
/// music come back smoothly between words instead of pumping on each one.
pub const DUCK: &str = "sidechaincompress=threshold=0.02:ratio=4:attack=20:release=600:knee=4:makeup=1";

/// Output files of a mixdown. The stems let checks compare voice against
/// the music that is actually heard (after ducking).
pub struct Stems {
    pub mix: PathBuf,
    pub voice: PathBuf,
    pub music: PathBuf,
}

/// Renders the mix (stereo 48 kHz WAV) from project time 0 to `total`
/// seconds, plus the voice and ducked-music stems, in one ffmpeg run.
pub fn mixdown(clips: &[MixClip], total: f64, out_dir: &Path) -> Result<Stems> {
    std::fs::create_dir_all(out_dir)?;
    let total = total.max(0.1);
    let mut cmd = Command::new(ffmpeg_bin());
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"]);
    let mut graph = Vec::new();
    let mut buses: [Vec<String>; 3] = Default::default();
    let mut input = 0;
    for c in clips {
        // Before project time 0: skip into the source instead.
        let skip = (-c.start).max(0.0);
        let (sin, sout) = (c.source_in + skip, c.source_out);
        if sout <= sin || c.start >= total {
            continue;
        }
        cmd.arg("-i").arg(&c.path);
        let dur = sout - sin;
        let delay_ms = (c.start.max(0.0) * 1000.0).round() as i64;
        let mut chain = format!(
            "[{input}:a]atrim=start={sin:.6}:end={sout:.6},asetpts=PTS-STARTPTS,aresample={MIX_RATE},aformat=sample_fmts=fltp:channel_layouts=stereo,volume={:.3}dB",
            c.gain_db
        );
        if c.fade_in > 0.0 {
            chain += &format!(",afade=t=in:st=0:d={:.4}", c.fade_in.min(dur));
        }
        if c.fade_out > 0.0 {
            let d = c.fade_out.min(dur);
            chain += &format!(",afade=t=out:st={:.4}:d={d:.4}", dur - d);
        }
        chain += &format!(",adelay={delay_ms}:all=1[c{input}]");
        graph.push(chain);
        let bus = match c.role {
            AudioRole::Voice => 0,
            AudioRole::Music => 1,
            AudioRole::Sfx => 2,
        };
        buses[bus].push(format!("[c{input}]"));
        input += 1;
    }
    let pad = format!("apad=whole_dur={total:.6},atrim=0:{total:.6}");
    for (i, name) in ["voice", "music", "sfx"].iter().enumerate() {
        if buses[i].is_empty() {
            graph.push(format!("anullsrc=r={MIX_RATE}:cl=stereo,atrim=0:{total:.6}[{name}]"));
        } else {
            graph.push(format!("{}amix=inputs={}:normalize=0:duration=longest,{pad}[{name}]", buses[i].concat(), buses[i].len()));
        }
    }
    graph.push("[voice]asplit=3[v_mix][v_sc][v_out]".into());
    graph.push(format!("[music][v_sc]{DUCK},asplit=2[m_mix][m_out]"));
    // Peak safety on the final mix only; the checks still read true peak.
    graph.push("[v_mix][m_mix][sfx]amix=inputs=3:normalize=0,alimiter=limit=0.891:attack=5:release=50:level=false[mix]".into());
    cmd.args(["-filter_complex", &graph.join(";")]);
    let stems = Stems { mix: out_dir.join("mix.wav"), voice: out_dir.join("voice.wav"), music: out_dir.join("music_ducked.wav") };
    for (label, path) in [("[mix]", &stems.mix), ("[v_out]", &stems.voice), ("[m_out]", &stems.music)] {
        cmd.args(["-map", label, "-c:a", "pcm_f32le", "-ar", &MIX_RATE.to_string()]).arg(path);
    }
    let out = cmd.stderr(Stdio::piped()).output().with_context(|| format!("running {}", ffmpeg_bin()))?;
    if !out.status.success() {
        bail!("mixdown failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(stems)
}

/// Mixes the whole project timeline (length = project duration) into
/// `out_dir` (usually `<project>/.cache/audio`). None when there is no audio.
pub fn mix_project(project: &Project, dir: Option<&Path>, out_dir: &Path) -> Result<Option<Stems>> {
    let clips = plan(project, dir)?;
    if clips.is_empty() {
        return Ok(None);
    }
    let total = project.settings.seconds(project.settings.duration as f64);
    mixdown(&clips, total, out_dir).map(Some)
}

/// One-step voice clean-up into a new file (the original is kept): rumble
/// high-pass, FFT noise reduction, de-essing, EBU R128 loudness
/// normalization to `target_lufs`, and a limiter for peak safety.
pub fn clean_voice(input: &Path, output: &Path, target_lufs: f64) -> Result<()> {
    if !(-40.0..=-5.0).contains(&target_lufs) {
        bail!("target loudness {target_lufs} LUFS is out of range; use -40 to -5 (e.g. -16 for voice on the web)");
    }
    let chain = format!(
        "highpass=f=80,afftdn=nr=12:nf=-40,deesser=i=0.4:f=0.5,loudnorm=I={target_lufs}:TP=-1.5:LRA=11,alimiter=limit=0.84:level=false,aresample={MIX_RATE}"
    );
    let out = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(input)
        .args(["-vn", "-af", &chain, "-c:a", "pcm_s24le"])
        .arg(output)
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        bail!("cleaning {}: {}", input.display(), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

// ---- checks -------------------------------------------------------------

/// A problem an agent can act on.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AudioIssue {
    /// Seconds on the project clock where it happens.
    pub time_s: f64,
    /// Clip name, or "mix".
    pub element: String,
    pub kind: String,
    pub message: String,
    pub fix: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Loudness {
    pub integrated_lufs: f64,
    pub range_lu: f64,
    pub true_peak_dbtp: f64,
}

/// EBU R128 integrated loudness, loudness range and true peak (ffmpeg ebur128).
pub fn loudness(path: &Path) -> Result<Loudness> {
    let out = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-af", "ebur128=peak=true", "-f", "null", "-"])
        .output()?;
    let text = String::from_utf8_lossy(&out.stderr);
    let summary = text.rsplit("Summary:").next().unwrap_or("");
    let grab = |label: &str| -> Option<f64> {
        let i = summary.find(label)?;
        summary[i + label.len()..].split_whitespace().next()?.parse().ok()
    };
    match (grab("I:"), grab("LRA:"), grab("Peak:")) {
        (Some(i), Some(lra), Some(tp)) => Ok(Loudness { integrated_lufs: i, range_lu: lra, true_peak_dbtp: tp }),
        _ => bail!("could not read loudness of {}", path.display()),
    }
}

fn db(x: f32) -> f64 {
    20.0 * (x.max(1e-9) as f64).log10()
}

/// RMS level in dBFS per window of `win` samples.
fn rms_db(pcm: &[f32], win: usize) -> Vec<f64> {
    pcm.chunks(win).map(|c| db((c.iter().map(|s| s * s).sum::<f32>() / c.len().max(1) as f32).sqrt())).collect()
}

/// Sudden sample jumps far above the local signal: clicks and edit
/// discontinuities. Returns times in seconds (merged within 50 ms).
pub fn find_clicks(pcm: &[f32]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    if pcm.len() < 64 {
        return out;
    }
    let d: Vec<f32> = pcm.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let win = 32;
    for i in win..d.len().saturating_sub(win) {
        if d[i] < 0.2 {
            continue;
        }
        let local = (d[i - win..i].iter().sum::<f32>() + d[i + 1..i + 1 + win].iter().sum::<f32>()) / (2 * win) as f32;
        if d[i] > 12.0 * local.max(0.002) {
            let t = i as f64 / MIX_RATE as f64;
            if out.last().is_none_or(|l| t - l > 0.05) {
                out.push(t);
            }
        }
    }
    out
}

/// Targets for the checks.
#[derive(Clone, Debug, Serialize)]
pub struct Targets {
    /// Integrated loudness target: -14 (streaming/web) or -23 (EBU broadcast).
    pub lufs: f64,
    /// Allowed distance from the target, in LU.
    pub tolerance: f64,
    pub max_true_peak: f64,
    /// Voice should sit at least this many dB above the (ducked) music.
    pub min_voice_over_music: f64,
    /// Silence longer than this (seconds) is reported.
    pub max_silence: f64,
}

impl Default for Targets {
    fn default() -> Self {
        Self { lufs: -14.0, tolerance: 2.0, max_true_peak: -1.0, min_voice_over_music: 6.0, max_silence: 2.0 }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioReport {
    pub loudness: Option<Loudness>,
    pub issues: Vec<AudioIssue>,
}

fn clip_at(clips: &[MixClip], t: f64, prefer: Option<AudioRole>) -> String {
    let playing = clips.iter().filter(|c| t >= c.start && t < c.end());
    let mut best: Option<&MixClip> = None;
    for c in playing {
        if best.is_none() || Some(c.role) == prefer {
            best = Some(c);
        }
    }
    best.map_or("mix".into(), |c| c.name.clone())
}

/// The clip that starts or ends within 30 ms of `t` (edit clicks).
fn clip_edge_at(clips: &[MixClip], t: f64) -> Option<String> {
    clips
        .iter()
        .map(|c| (c, (c.start - t).abs().min((c.end() - t).abs())))
        .filter(|(_, d)| *d < 0.03)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(c, _)| c.name.clone())
}

/// Mixes the project and checks it. `work_dir` holds the rendered stems.
pub fn check_project(project: &Project, dir: Option<&Path>, work_dir: &Path, targets: &Targets) -> Result<AudioReport> {
    let clips = plan(project, dir)?;
    let mut issues = Vec::new();
    for c in project.audio.iter().filter(|c| !c.muted) {
        if c.start_seconds(project).is_none() {
            issues.push(AudioIssue {
                time_s: 0.0,
                element: c.name.clone(),
                kind: "missing_marker".into(),
                message: format!("clip is attached to marker {:?}, which does not exist, so it is silent", c.marker.as_deref().unwrap_or("")),
                fix: "move the clip to a frame or recreate the marker".into(),
            });
        }
    }
    if clips.is_empty() {
        return Ok(AudioReport { loudness: None, issues });
    }
    let total = project.settings.seconds(project.settings.duration as f64);

    // Per clip: clipped recordings, and hard edges (no fade where the
    // audio is loud at the cut), which click.
    let mut edge_clicks: Vec<f64> = Vec::new();
    for c in &clips {
        let pcm = decode(&c.path, 1)?;
        let start = (c.source_in * MIX_RATE as f64) as usize;
        let end = ((c.source_out * MIX_RATE as f64) as usize).min(pcm.len());
        let gain = 10f64.powf(c.gain_db / 20.0) as f32;
        let edge = (MIX_RATE / 500) as usize; // 2 ms
        let loud = |a: usize, b: usize| pcm[a.min(pcm.len())..b.min(pcm.len())].iter().any(|s| (s * gain).abs() > 0.05);
        for (at_start, faded, t, (a, b)) in [
            (true, c.fade_in > 0.0, c.start, (start, start + edge)),
            (false, c.fade_out > 0.0, c.end(), (end.saturating_sub(edge), end)),
        ] {
            if !faded && start < end && loud(a, b) && t > 0.0 && t < total {
                edge_clicks.push(t);
                issues.push(AudioIssue {
                    time_s: t,
                    element: c.name.clone(),
                    kind: "click".into(),
                    message: format!("the clip {} abruptly with no fade, which clicks", if at_start { "starts" } else { "ends" }),
                    fix: format!("set {} to 0.01 s (10 ms) or more", if at_start { "fade_in" } else { "fade_out" }),
                });
            }
        }
        if let Some(i) = pcm[start.min(end)..end].iter().position(|s| s.abs() >= 0.999) {
            let n = pcm[start.min(end)..end].iter().filter(|s| s.abs() >= 0.999).count();
            issues.push(AudioIssue {
                time_s: c.start + i as f64 / MIX_RATE as f64,
                element: c.name.clone(),
                kind: "clipping".into(),
                message: format!("the recording is clipped ({n} samples at full scale)"),
                fix: "re-record lower, or replace this phrase; gain cannot undo clipping".into(),
            });
        }
    }

    let stems = mixdown(&clips, total, work_dir)?;
    let lo = loudness(&stems.mix)?;
    // EBU R128 integrates 400 ms blocks with gating: under about a second
    // (or silence) there is nothing meaningful to compare with the target.
    let measurable = total >= 1.0 && lo.integrated_lufs > -69.0;
    if measurable && (lo.integrated_lufs - targets.lufs).abs() > targets.tolerance {
        let delta = targets.lufs - lo.integrated_lufs;
        issues.push(AudioIssue {
            time_s: 0.0,
            element: "mix".into(),
            kind: "loudness".into(),
            message: format!("integrated loudness is {:.1} LUFS; target is {:.1} +/- {:.1}", lo.integrated_lufs, targets.lufs, targets.tolerance),
            fix: format!("change clip gains by about {delta:+.1} dB (or run clean_voice on voice clips)"),
        });
    }
    if lo.true_peak_dbtp > targets.max_true_peak {
        issues.push(AudioIssue {
            time_s: 0.0,
            element: "mix".into(),
            kind: "true_peak".into(),
            message: format!("true peak is {:.1} dBTP; the limit is {:.1}", lo.true_peak_dbtp, targets.max_true_peak),
            fix: "lower the loudest clips a few dB".into(),
        });
    }

    let mix = decode(&stems.mix, 1)?;
    for t in find_clicks(&mix).into_iter().filter(|t| edge_clicks.iter().all(|e| (e - t).abs() > 0.05)) {
        issues.push(AudioIssue {
            time_s: t,
            element: clip_edge_at(&clips, t).unwrap_or_else(|| clip_at(&clips, t, None)),
            kind: "click".into(),
            message: "a click or discontinuity (a sudden jump in the waveform)".into(),
            fix: "add a short fade (5-10 ms) at the clip's edge, or trim to a zero crossing".into(),
        });
    }

    // Voice masked by music: compare stems over 100 ms windows where voice plays.
    let win = (MIX_RATE / 10) as usize;
    let v = rms_db(&decode(&stems.voice, 1)?, win);
    let m = rms_db(&decode(&stems.music, 1)?, win);
    let mut run: Option<(usize, f64)> = None;
    let flush = |run: &mut Option<(usize, f64)>, end: usize, issues: &mut Vec<AudioIssue>| {
        if let Some((start, worst)) = run.take()
            && end - start >= 3
        {
            let t = start as f64 * 0.1;
            issues.push(AudioIssue {
                time_s: t,
                element: clip_at(&clips, t, Some(AudioRole::Voice)),
                kind: "masked_voice".into(),
                message: format!(
                    "music masks the voice for {:.1} s (voice only {worst:.1} dB above music; want {:.0} dB)",
                    (end - start) as f64 * 0.1,
                    targets.min_voice_over_music
                ),
                fix: format!("lower the music under this line by about {:.0} dB, or raise the voice", targets.min_voice_over_music - worst),
            });
        }
    };
    for i in 0..v.len().min(m.len()) {
        let ratio = v[i] - m[i];
        if v[i] > -40.0 && ratio < targets.min_voice_over_music {
            let worst = run.map_or(ratio, |(_, w)| w.min(ratio));
            run = Some((run.map_or(i, |(s, _)| s), worst));
        } else {
            flush(&mut run, i, &mut issues);
        }
    }
    flush(&mut run, v.len().min(m.len()), &mut issues);

    // Silence: the whole mix below -50 dBFS for longer than allowed.
    let levels = rms_db(&mix, win);
    let mut start: Option<usize> = None;
    for i in 0..=levels.len() {
        let quiet = levels.get(i).is_some_and(|l| *l < -50.0);
        match (quiet, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let dur = (i - s) as f64 * 0.1;
                if dur > targets.max_silence {
                    issues.push(AudioIssue {
                        time_s: s as f64 * 0.1,
                        element: "mix".into(),
                        kind: "silence".into(),
                        message: format!("{dur:.1} s of silence"),
                        fix: "fill it with music or room tone, or tighten the cut".into(),
                    });
                }
                start = None;
            }
            _ => {}
        }
    }
    issues.sort_by(|a, b| a.time_s.total_cmp(&b.time_s));
    Ok(AudioReport { loudness: Some(lo), issues })
}

// ---- transcript (optional, local whisper.cpp) ---------------------------

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Word {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// whisper.cpp's CLI and a model, if installed: `KOMPY_WHISPER` (binary) and
/// `KOMPY_WHISPER_MODEL`, else `whisper-cli` on PATH with a model in
/// ~/.cache/whisper or ~/.local/share/whisper.
pub fn whisper() -> Option<(PathBuf, PathBuf)> {
    let bin = std::env::var_os("KOMPY_WHISPER").map(PathBuf::from).or_else(|| {
        std::env::var_os("PATH")?.to_str()?.split(':').map(|d| Path::new(d).join("whisper-cli")).find(|p| p.is_file())
    })?;
    let model = std::env::var_os("KOMPY_WHISPER_MODEL").map(PathBuf::from).or_else(|| {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        [".cache/whisper", ".local/share/whisper"].iter().flat_map(|d| std::fs::read_dir(home.join(d)).ok()).flatten().flatten().map(|e| e.path()).find(|p| {
            p.extension().is_some_and(|e| e == "bin") && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ggml"))
        })
    })?;
    Some((bin, model))
}

/// Word-level transcript of a file with whisper.cpp (`-ml 1` = one word per
/// segment), times in seconds from the file start.
pub fn transcribe(path: &Path, work_dir: &Path) -> Result<Vec<Word>> {
    let Some((bin, model)) = whisper() else {
        bail!("transcription needs whisper.cpp: install it (brew install whisper-cpp) and a ggml model in ~/.cache/whisper, or set KOMPY_WHISPER and KOMPY_WHISPER_MODEL");
    };
    std::fs::create_dir_all(work_dir)?;
    let wav = work_dir.join("transcribe_16k.wav");
    let st = Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(&wav)
        .status()?;
    if !st.success() {
        bail!("could not prepare {} for transcription", path.display());
    }
    let base = work_dir.join("transcript");
    let out = Command::new(&bin).arg("-m").arg(&model).arg("-f").arg(&wav).args(["-ml", "1", "-oj", "-of"]).arg(&base).output()?;
    if !out.status.success() {
        bail!("whisper failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(base.with_extension("json"))?)?;
    let words = v["transcription"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let text = s["text"].as_str()?.trim().to_string();
                    (!text.is_empty()).then(|| Word {
                        start: s["offsets"]["from"].as_f64().unwrap_or(0.0) / 1000.0,
                        end: s["offsets"]["to"].as_f64().unwrap_or(0.0) / 1000.0,
                        text,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(words)
}

fn norm_words(s: &str) -> Vec<String> {
    s.split_whitespace()
        .map(|w| w.chars().filter(|c| c.is_alphanumeric() || *c == '\'').collect::<String>().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Script lines (one per line of `script`) not found in the transcript: a
/// line counts as present when 80% of its words appear in order.
pub fn missing_lines(script: &str, words: &[Word]) -> Vec<String> {
    let heard: Vec<String> = words.iter().flat_map(|w| norm_words(&w.text)).collect();
    script
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter(|line| {
            let want = norm_words(line);
            let mut j = 0;
            let mut found = 0;
            for w in &want {
                if let Some(k) = heard[j..].iter().position(|h| h == w) {
                    j += k + 1;
                    found += 1;
                }
            }
            (found as f64) < 0.8 * want.len() as f64
        })
        .map(String::from)
        .collect()
}

/// Writes interleaved f32 samples as a 16-bit PCM WAV (recordings).
pub fn write_wav(path: &Path, samples: &[f32], rate: u32, channels: u16) -> Result<()> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend(b"RIFF");
    b.extend((36 + data_len).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(channels.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * channels as u32 * 2).to_le_bytes());
    b.extend((channels * 2).to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(data_len.to_le_bytes());
    for s in samples {
        b.extend(((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, b).with_context(|| format!("writing {}", path.display()))
}
