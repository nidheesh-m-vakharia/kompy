//! Audio playback and recording.
//!
//! Playback plays the same mix that exports carry (voice, music ducked under
//! voice, effects; rendered by ffmpeg into `.cache/audio/playback` whenever
//! the clips change) through cpal, following the playhead. Recording captures
//! the default input device while the picture plays from a second before the
//! chosen frame, then adds the take as a voice clip.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use gpui::{Context, Window};
use kompy_core::{AudioClip, AudioRole, Command};
use kompy_media::audio::{self, MIX_RATE};
use parking_lot::Mutex;

use crate::workspace::Workspace;

/// What the output callback reads.
#[derive(Default)]
struct Shared {
    /// Stereo interleaved at `MIX_RATE`, from project time 0.
    buf: Arc<Vec<f32>>,
    /// Read position in source frames.
    pos: f64,
    playing: bool,
}

struct Recording {
    _stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    /// Project frame the take starts at (the pre-roll start).
    start_frame: i64,
}

/// A gesture on an audio lane.
#[derive(Clone, Debug)]
pub enum LaneDrag {
    Move { clip: String, start_x: f32, start: i64, key: String },
    TrimIn { clip: String, start_x: f32, start: i64, source_in: f64, key: String },
    TrimOut { clip: String, start_x: f32, source_out: f64, key: String },
}

#[derive(Default)]
pub struct AudioState {
    shared: Arc<Mutex<Shared>>,
    stream: Option<cpal::Stream>,
    out_rate: u32,
    /// Hash of what the current mix was made from.
    mixed: Option<u64>,
    mixing: bool,
    was_playing: bool,
    recording: Option<Recording>,
    pub error: Option<String>,
    /// File length (seconds) and waveform peaks (100 per second), by path.
    pub lengths: HashMap<PathBuf, f64>,
    pub peaks: HashMap<PathBuf, Arc<Vec<(f32, f32)>>>,
    pending: HashSet<PathBuf>,
    pub drag: Option<LaneDrag>,
    /// Track area bounds of the lanes (for pixel -> frame mapping).
    pub track: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
}

pub const PEAKS_PER_SEC: u32 = 100;
const PREROLL_SECONDS: f64 = 1.0;

impl AudioState {
    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    fn ensure_stream(&mut self) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no audio output device")?;
        let config = device.default_output_config().map_err(|e| format!("audio output: {e}"))?.config();
        let channels = config.channels as usize;
        let out_rate = config.sample_rate;
        let step = MIX_RATE as f64 / out_rate as f64;
        let shared = self.shared.clone();
        let stream = device
            .build_output_stream::<f32, _, _>(
                config,
                move |out, _| fill(&mut shared.lock(), out, channels, step),
                |e| log::warn!("audio output: {e}"),
                None,
            )
            .map_err(|e| format!("audio output: {e}"))?;
        stream.play().map_err(|e| format!("audio output: {e}"))?;
        log::info!("audio output started: {} ch at {out_rate} Hz", channels);
        self.out_rate = out_rate;
        self.stream = Some(stream);
        Ok(())
    }
}

/// Fills an interleaved output buffer from the mix at the read position,
/// resampling linearly by `step` source frames per output frame.
fn fill(s: &mut Shared, out: &mut [f32], channels: usize, step: f64) {
    let buf = s.buf.clone();
    let frames = buf.len() / 2;
    for frame in out.chunks_mut(channels) {
        let (l, r) = if s.playing && frames > 1 {
            let i = s.pos as usize;
            let t = (s.pos - i as f64) as f32;
            let at = |k: usize, c: usize| buf.get(k.min(frames - 1) * 2 + c).copied().unwrap_or(0.0);
            s.pos += step;
            if i >= frames { (0.0, 0.0) } else { (at(i, 0) * (1.0 - t) + at(i + 1, 0) * t, at(i, 1) * (1.0 - t) + at(i + 1, 1) * t) }
        } else {
            (0.0, 0.0)
        };
        for (c, v) in frame.iter_mut().enumerate() {
            *v = match c {
                0 => l,
                1 => r,
                _ => 0.0,
            };
        }
    }
}

/// What the mix depends on.
fn mix_key(ws: &Workspace) -> u64 {
    use std::hash::{Hash, Hasher};
    let p = &ws.project;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(&p.audio).unwrap_or_default().hash(&mut h);
    serde_json::to_string(&p.markers).unwrap_or_default().hash(&mut h);
    (p.settings.duration, p.settings.frame_rate.num, p.settings.frame_rate.den).hash(&mut h);
    h.finish()
}

/// Called once per workspace render: keeps the mix, waveform data and the
/// output stream in step with the project and the playhead.
pub fn sync(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let dir = ws.dir();
    // Lengths and peaks of new files, off the UI thread.
    for c in ws.project.audio.clone() {
        let path = audio::resolve(dir.as_deref(), &c);
        if ws.audio.peaks.contains_key(&path) || !ws.audio.pending.insert(path.clone()) {
            continue;
        }
        let cache = dir.as_ref().map(|d| d.join(kompy_core::file::CACHE_DIR).join("peaks"));
        let task = cx.background_executor().spawn(async move {
            let len = audio::probe(&path).map(|i| i.duration);
            let peaks = audio::peaks(&path, PEAKS_PER_SEC, cache.as_deref());
            (path, len, peaks)
        });
        cx.spawn(async move |this, cx| {
            let (path, len, peaks) = task.await;
            let _ = this.update(cx, |ws, cx| {
                match (len, peaks) {
                    (Ok(l), Ok(p)) => {
                        ws.audio.lengths.insert(path.clone(), l);
                        ws.audio.peaks.insert(path, Arc::new(p));
                    }
                    (Err(e), _) | (_, Err(e)) => ws.audio.error = Some(format!("{}: {e:#}", path.display())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Re-mix when the clips change.
    let key = mix_key(ws);
    if ws.audio.mixed != Some(key) && !ws.audio.mixing {
        ws.audio.mixing = true;
        let project = (*ws.project).clone();
        let work = dir.as_ref().map(|d| d.join(kompy_core::file::CACHE_DIR)).unwrap_or_else(std::env::temp_dir).join("audio").join("playback");
        let task = cx.background_executor().spawn(async move {
            match audio::mix_project(&project, dir.as_deref(), &work) {
                Ok(Some(stems)) => audio::decode(&stems.mix, 2).map(Some),
                Ok(None) => Ok(None),
                Err(e) => Err(e),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |ws, cx| {
                ws.audio.mixing = false;
                ws.audio.mixed = Some(key);
                match result {
                    Ok(buf) => {
                        ws.audio.shared.lock().buf = Arc::new(buf.unwrap_or_default());
                        ws.audio.error = None;
                    }
                    Err(e) => ws.audio.error = Some(format!("audio mix: {e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // Follow the playhead.
    let fps = ws.project.settings.frame_rate.as_f64();
    let playing = ws.playing.is_some();
    let has_audio = !ws.audio.shared.lock().buf.is_empty();
    if playing && (has_audio || ws.audio.is_recording()) && ws.audio.stream.is_none() {
        if let Err(e) = ws.audio.ensure_stream() {
            ws.audio.error = Some(e);
        }
    }
    if let Some((start, frame0)) = ws.playing {
        // Where the picture clock says we are (it loops over the duration).
        let dur = ws.project.settings.duration.max(1) as f64 / fps;
        let t = (frame0 as f64 / fps + start.elapsed().as_secs_f64()).rem_euclid(dur);
        let target = t * MIX_RATE as f64;
        let mut s = ws.audio.shared.lock();
        if !ws.audio.was_playing || (s.pos - target).abs() > 0.08 * MIX_RATE as f64 {
            s.pos = target;
        }
        s.playing = true;
    } else if ws.audio.was_playing {
        ws.audio.shared.lock().playing = false;
        if ws.audio.recording.is_some() {
            stop_recording(ws, cx);
        }
    }
    ws.audio.was_playing = playing;
    let _ = window;
}

/// Starts recording from the default input while the picture plays from a
/// second before the playhead.
pub fn start_recording(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    if ws.dir().is_none() {
        ws.flash("Save the project first: recordings go in its media folder.", cx);
        return;
    }
    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        ws.flash("No microphone found. Connect one, or pick it as the input in System Settings > Sound.", cx);
        return;
    };
    let supported = match device.default_input_config() {
        Ok(c) => c,
        Err(e) => {
            ws.flash(format!("Microphone unavailable ({e}). Allow access in System Settings > Privacy & Security > Microphone."), cx);
            return;
        }
    };
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let err = |e: cpal::Error| log::warn!("microphone: {e}");
    // Mono: average the input channels.
    let stream = match supported.sample_format() {
        cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            supported.config(),
            move |data, _| sink.lock().extend(data.chunks(channels).map(|f| f.iter().map(|s| *s as f32 / 32768.0).sum::<f32>() / channels as f32)),
            err,
            None,
        ),
        _ => device.build_input_stream::<f32, _, _>(
            supported.config(),
            move |data, _| sink.lock().extend(data.chunks(channels).map(|f| f.iter().sum::<f32>() / channels as f32)),
            err,
            None,
        ),
    };
    let stream = match stream.and_then(|s| s.play().map(|_| s).map_err(|e| cpal::Error::from(e))) {
        Ok(s) => s,
        Err(e) => {
            ws.flash(format!("Could not start recording ({e}). Allow microphone access in System Settings > Privacy & Security > Microphone."), cx);
            return;
        }
    };
    let fps = ws.project.settings.frame_rate.as_f64();
    let start_frame = (ws.frame - (PREROLL_SECONDS * fps).round() as i64).max(0);
    ws.audio.recording = Some(Recording { _stream: stream, samples, rate, start_frame });
    ws.set_frame(start_frame, cx);
    if ws.playing.is_none() {
        ws.toggle_play(cx);
    }
    ws.flash("Recording. Press Space or the record button to stop.", cx);
}

/// Stops recording, writes the take into media/ and adds it as a voice clip.
pub fn stop_recording(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(rec) = ws.audio.recording.take() else { return };
    drop(rec._stream);
    if ws.playing.is_some() {
        ws.toggle_play(cx);
    }
    let samples = std::mem::take(&mut *rec.samples.lock());
    let Some(dir) = ws.dir() else { return };
    if samples.iter().all(|s| s.abs() < 1e-4) {
        ws.flash("Nothing was recorded (silence). Allow microphone access in System Settings > Privacy & Security > Microphone, then try again.", cx);
        return;
    }
    let n = (1..).find(|i| !dir.join(format!("media/take_{i:03}.wav")).exists()).unwrap_or(1);
    let rel = format!("media/take_{n:03}.wav");
    if let Err(e) = audio::write_wav(&dir.join(&rel), &samples, rec.rate, 1) {
        ws.flash(format!("Could not save the recording: {e:#}"), cx);
        return;
    }
    let clip = AudioClip {
        id: String::new(),
        name: format!("take {n}"),
        file: rel,
        role: AudioRole::Voice,
        start: rec.start_frame,
        marker: None,
        source_in: 0.0,
        source_out: None,
        gain_db: 0.0,
        fade_in: 0.01,
        fade_out: 0.01,
        muted: false,
    };
    if ws.apply(Command::AddAudio { clip }, None, cx).is_some() {
        ws.flash(format!("Recorded take {n} ({:.1} s)", samples.len() as f64 / rec.rate as f64), cx);
    }
}

pub fn toggle_recording(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    if ws.audio.is_recording() {
        stop_recording(ws, cx);
    } else {
        start_recording(ws, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_resamples_and_follows_the_play_state() {
        // Stereo ramp: left = i, right = -i.
        let buf: Vec<f32> = (0..100).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let mut s = Shared { buf: Arc::new(buf), pos: 10.0, playing: true };
        let mut out = vec![9.0f32; 3 * 4];
        // 48 kHz mix into a 96 kHz, 3-channel device: half-frame steps.
        fill(&mut s, &mut out, 3, 0.5);
        assert_eq!(&out[0..3], &[10.0, -10.0, 0.0]);
        assert_eq!(&out[3..6], &[10.5, -10.5, 0.0]);
        assert_eq!(&out[9..12], &[11.5, -11.5, 0.0]);
        assert_eq!(s.pos, 12.0);
        // Paused: silence, position unchanged.
        s.playing = false;
        fill(&mut s, &mut out, 3, 0.5);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(s.pos, 12.0);
        // Past the end: silence.
        s.playing = true;
        s.pos = 200.0;
        fill(&mut s, &mut out, 3, 1.0);
        assert!(out.iter().all(|v| *v == 0.0));
    }

    /// Needs a real audio device (sandboxed shells cannot start CoreAudio).
    #[test]
    #[ignore]
    fn output_stream_opens_and_advances_the_read_position() {
        if cpal::default_host().default_output_device().is_none() {
            eprintln!("skipped: no audio output device");
            return;
        }
        let mut st = AudioState::default();
        // Half a second of silence, playing from the start.
        {
            let mut s = st.shared.lock();
            s.buf = Arc::new(vec![0.0; MIX_RATE as usize]);
            s.playing = true;
        }
        st.ensure_stream().expect("output stream");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let pos = st.shared.lock().pos;
        eprintln!("output at {} Hz advanced {pos:.0} source frames in 1.5 s", st.out_rate);
        assert!(pos > MIX_RATE as f64 * 0.1, "the callback consumes audio ({pos})");
    }
}
