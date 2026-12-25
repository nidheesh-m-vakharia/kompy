//! MCP tools for audio: clips on the shared timeline (voice, music, sfx),
//! one-step voice clean-up, the audio check report and transcripts.

use std::path::{Path, PathBuf};

use kompy_core::policy::PathPolicy;
use kompy_core::{AudioClip, AudioPatch, AudioRole, Command};
use kompy_media::audio::{self, AudioIssue, Targets};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::server::{KompyServer, ToolResult, fail, ok_json};

#[derive(Deserialize, JsonSchema)]
pub struct AddAudioArg {
    /// Audio or video file: relative to the project folder, or an approved path.
    pub file: String,
    /// voice, music or sfx. Music is ducked under voice in the mix.
    #[serde(default)]
    pub role: Option<RoleArg>,
    /// Name to refer to the clip by (default: the file name).
    #[serde(default)]
    pub name: Option<String>,
    /// Start frame; relative to `marker` when given (negative = before it).
    #[serde(default)]
    pub start: i64,
    /// Attach to a named marker: the clip moves when the marker moves.
    #[serde(default)]
    pub marker: Option<String>,
    #[serde(default)]
    pub source_in: Option<f64>,
    #[serde(default)]
    pub source_out: Option<f64>,
    #[serde(default)]
    pub gain_db: Option<f64>,
    #[serde(default)]
    pub fade_in: Option<f64>,
    #[serde(default)]
    pub fade_out: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct SetAudioArg {
    /// Clip id (e.g. "a_k3v9q2xa") or name.
    pub clip: String,
    /// Fields to change. Omitted fields stay; `marker: null` detaches the
    /// clip, `source_out: null` plays to the file's end. Keys: name, file,
    /// role, start, marker, source_in, source_out, gain_db, fade_in,
    /// fade_out, muted.
    pub patch: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RoleArg {
    Voice,
    Music,
    Sfx,
}

impl From<RoleArg> for AudioRole {
    fn from(r: RoleArg) -> Self {
        match r {
            RoleArg::Voice => AudioRole::Voice,
            RoleArg::Music => AudioRole::Music,
            RoleArg::Sfx => AudioRole::Sfx,
        }
    }
}

const PATCH_KEYS: &str = "name, file, role (voice|music|sfx), start, marker, source_in, source_out, gain_db, fade_in, fade_out, muted";

#[derive(Deserialize, JsonSchema)]
pub struct ClipArg {
    /// Clip id or name.
    pub clip: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct CleanVoiceArg {
    /// Clip id or name; its cleaned copy replaces the clip's file (undoable;
    /// the original file is kept on disk).
    pub clip: String,
    /// Loudness target for the cleaned voice, in LUFS (default -16).
    #[serde(default)]
    pub target_lufs: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
pub struct CheckAudioArg {
    /// Integrated loudness target: -14 for web/streaming (default), -23 for
    /// EBU broadcast.
    #[serde(default)]
    pub target_lufs: Option<f64>,
    /// Voice must sit at least this many dB above the ducked music (default 6).
    #[serde(default)]
    pub min_voice_over_music_db: Option<f64>,
    /// Optional script, one line per line: with whisper.cpp installed, every
    /// line must appear in the transcript of the voice.
    #[serde(default)]
    pub script: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct TranscribeArg {
    /// A clip id or name; omit to transcribe the voice of the whole mix.
    #[serde(default)]
    pub clip: Option<String>,
}

fn work_dir(dir: Option<&Path>, name: &str) -> PathBuf {
    dir.map(|d| d.join(kompy_core::file::CACHE_DIR)).unwrap_or_else(std::env::temp_dir).join("audio").join(name)
}

impl KompyServer {
    fn checked_file(&self, file: &str) -> Result<String, String> {
        let policy = PathPolicy::new(self.session().lock().dir());
        Ok(policy.check(file)?.to_string_lossy().into_owned())
    }

    fn snapshot(&self) -> (kompy_core::Project, Option<PathBuf>) {
        let s = self.session().lock();
        (s.project().clone(), s.dir().map(Path::to_path_buf))
    }
}

/// Every audio issue as JSON, for the check report.
pub fn issues_json(issues: &[AudioIssue]) -> serde_json::Value {
    json!(issues)
}

#[tool_router(router = audio_router, vis = "pub(crate)")]
impl KompyServer {
    #[tool(description = "Add an audio clip (voice, music or sfx) to the shared timeline, at a frame or attached to a named marker so it moves with it. Music is ducked under voice in the mix. Returns the new clip id.")]
    async fn add_audio(&self, Parameters(a): Parameters<AddAudioArg>, peer: Peer<RoleServer>) -> ToolResult {
        let file = match self.checked_file(&a.file) {
            Ok(f) => f,
            Err(e) => return fail(e),
        };
        let clip = AudioClip {
            id: String::new(),
            name: a.name.unwrap_or_default(),
            file,
            role: a.role.map(Into::into).unwrap_or_default(),
            start: a.start,
            marker: a.marker,
            source_in: a.source_in.unwrap_or(0.0),
            source_out: a.source_out,
            gain_db: a.gain_db.unwrap_or(0.0),
            fade_in: a.fade_in.unwrap_or(0.0),
            fade_out: a.fade_out.unwrap_or(0.0),
            muted: false,
        };
        let r = self.apply_cmd(Command::AddAudio { clip }, &peer);
        if let Ok(res) = &r
            && res.is_error != Some(true)
        {
            let s = self.session().lock();
            if let Some(c) = s.project().audio.last() {
                return ok_json(json!({"ok": true, "id": c.id, "name": c.name, "start_frame": c.start_frame(s.project())}));
            }
        }
        r
    }

    #[tool(description = "Change an audio clip: move it (start / marker), trim (source_in, source_out in seconds), gain_db, fades, role, mute. One undo step.")]
    async fn set_audio(&self, Parameters(a): Parameters<SetAudioArg>, peer: Peer<RoleServer>) -> ToolResult {
        if let Some(k) = a.patch.keys().find(|k| !PATCH_KEYS.split(", ").any(|v| v.split(' ').next() == Some(k.as_str()))) {
            return fail(format!("unknown audio field {k:?}; valid fields: {PATCH_KEYS}"));
        }
        let mut patch: AudioPatch = match serde_json::from_value(serde_json::Value::Object(a.patch)) {
            Ok(p) => p,
            Err(e) => return fail(format!("invalid audio patch: {e}; valid fields: {PATCH_KEYS}")),
        };
        if let Some(f) = &patch.file {
            match self.checked_file(f) {
                Ok(f) => patch.file = Some(f),
                Err(e) => return fail(e),
            }
        }
        self.apply_cmd(Command::SetAudio { clip: a.clip, patch }, &peer)
    }

    #[tool(description = "Remove an audio clip from the timeline (the file stays on disk).")]
    async fn remove_audio(&self, Parameters(a): Parameters<ClipArg>, peer: Peer<RoleServer>) -> ToolResult {
        self.apply_cmd(Command::RemoveAudio { clip: a.clip }, &peer)
    }

    #[tool(description = "List audio clips with their resolved start (frame and seconds), length, role, gain, fades and attached marker, plus the project's markers.")]
    async fn list_audio(&self) -> ToolResult {
        let (p, dir) = self.snapshot();
        let clips: Vec<_> = p
            .audio
            .iter()
            .map(|c| {
                let length = audio::probe(&audio::resolve(dir.as_deref(), c)).ok().map(|i| c.source_out.unwrap_or(i.duration).min(i.duration) - c.source_in);
                json!({
                    "id": c.id, "name": c.name, "file": c.file, "role": c.role.name(),
                    "start_frame": c.start_frame(&p), "start_seconds": c.start_seconds(&p),
                    "marker": c.marker, "offset_frames": c.start, "length_seconds": length,
                    "source_in": c.source_in, "source_out": c.source_out,
                    "gain_db": c.gain_db, "fade_in": c.fade_in, "fade_out": c.fade_out, "muted": c.muted,
                })
            })
            .collect();
        ok_json(json!({"clips": clips, "markers": p.markers}))
    }

    #[tool(description = "Clean up a voice clip in one step (rumble high-pass, noise reduction, de-essing, loudness normalization, peak limiter). Writes a new file next to the original and points the clip at it (undoable).")]
    async fn clean_voice(&self, Parameters(a): Parameters<CleanVoiceArg>, peer: Peer<RoleServer>) -> ToolResult {
        let (p, dir) = self.snapshot();
        let Some(i) = p.find_audio(&a.clip) else {
            return fail(format!("no audio clip with id or name {:?}; see list_audio", a.clip));
        };
        let c = &p.audio[i];
        let src = audio::resolve(dir.as_deref(), c);
        let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "voice".into());
        let out = src.with_file_name(format!("{stem}_clean.wav"));
        let target = a.target_lufs.unwrap_or(-16.0);
        let (src2, out2) = (src.clone(), out.clone());
        let r = tokio::task::spawn_blocking(move || audio::clean_voice(&src2, &out2, target)).await;
        match r {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return fail(format!("{e:#}")),
            Err(e) => return fail(e.to_string()),
        }
        let stored = match &dir {
            Some(d) => kompy_core::file::relative_to(&out, d),
            None => out.clone(),
        };
        let patch = AudioPatch { file: Some(stored.to_string_lossy().into_owned()), ..Default::default() };
        self.apply_cmd(Command::SetAudio { clip: c.id.clone(), patch }, &peer)
    }

    #[tool(description = "Check the audio mix and report problems an agent can act on, each with a time, the clip name, a message and a fix: loudness vs target (EBU R128), true peak, clipped recordings, clicks and hard edits, music masking the voice, silence, missing markers, and (with whisper.cpp) script lines missing from the transcript.")]
    async fn check_audio(&self, Parameters(a): Parameters<CheckAudioArg>) -> ToolResult {
        let (p, dir) = self.snapshot();
        let mut targets = Targets::default();
        if let Some(t) = a.target_lufs {
            targets.lufs = t;
        }
        if let Some(m) = a.min_voice_over_music_db {
            targets.min_voice_over_music = m;
        }
        let script = a.script;
        let r = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
            let work = work_dir(dir.as_deref(), "check");
            let mut report = audio::check_project(&p, dir.as_deref(), &work, &targets)?;
            let mut transcript = None;
            if let Some(script) = script.filter(|s| !s.trim().is_empty()) {
                if audio::whisper().is_some() && work.join("voice.wav").exists() {
                    let words = audio::transcribe(&work.join("voice.wav"), &work)?;
                    for line in audio::missing_lines(&script, &words) {
                        report.issues.push(AudioIssue {
                            time_s: 0.0,
                            element: "voice".into(),
                            kind: "missing_line".into(),
                            message: format!("script line not heard in the voice: {line:?}"),
                            fix: "record or add the missing line, or check the clip that should contain it".into(),
                        });
                    }
                    transcript = Some(words);
                } else {
                    report.issues.push(AudioIssue {
                        time_s: 0.0,
                        element: "voice".into(),
                        kind: "transcript_unavailable".into(),
                        message: "script given, but whisper.cpp is not installed, so the transcript was not checked".into(),
                        fix: "brew install whisper-cpp and put a ggml model in ~/.cache/whisper".into(),
                    });
                }
            }
            Ok(json!({"loudness": report.loudness, "target_lufs": targets.lufs, "issues": issues_json(&report.issues), "transcript": transcript}))
        })
        .await;
        match r {
            Ok(Ok(v)) => ok_json(v),
            Ok(Err(e)) => fail(format!("{e:#}")),
            Err(e) => fail(e.to_string()),
        }
    }

    #[tool(description = "Transcribe a clip (or the whole voice track) with local whisper.cpp, returning words with start/end seconds on the project clock. Needs whisper-cli and a ggml model.")]
    async fn transcribe(&self, Parameters(a): Parameters<TranscribeArg>) -> ToolResult {
        let (p, dir) = self.snapshot();
        let r = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
            let work = work_dir(dir.as_deref(), "transcribe");
            let (path, offset) = match a.clip {
                Some(c) => {
                    let i = p.find_audio(&c).ok_or_else(|| anyhow::anyhow!("no audio clip with id or name {c:?}; see list_audio"))?;
                    let clip = &p.audio[i];
                    (audio::resolve(dir.as_deref(), clip), clip.start_seconds(&p).unwrap_or(0.0) - clip.source_in)
                }
                None => {
                    let stems = audio::mix_project(&p, dir.as_deref(), &work)?.ok_or_else(|| anyhow::anyhow!("the project has no audio"))?;
                    (stems.voice, 0.0)
                }
            };
            let words: Vec<audio::Word> = audio::transcribe(&path, &work)?
                .into_iter()
                .map(|w| audio::Word { start: w.start + offset, end: w.end + offset, text: w.text })
                .collect();
            Ok(json!({"words": words}))
        })
        .await;
        match r {
            Ok(Ok(v)) => ok_json(v),
            Ok(Err(e)) => fail(format!("{e:#}")),
            Err(e) => fail(e.to_string()),
        }
    }
}
