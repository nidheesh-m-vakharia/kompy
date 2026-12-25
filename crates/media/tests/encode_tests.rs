use std::path::{Path, PathBuf};
use std::process::Command;

use kompy_core::Rational;
use kompy_media::Pixels;
use kompy_media::encode::*;

fn project() -> ProjectFormat {
    ProjectFormat { width: 64, height: 36, frame_rate: Rational::new(30, 1), duration: 30 }
}

fn settings(output: &str, codec: Codec) -> ExportSettings {
    ExportSettings {
        output: PathBuf::from(output),
        codec,
        start: 0,
        end: 10,
        width: None,
        height: None,
        frame_rate: None,
        quality: None,
        bitrate_kbps: None,
        bit_depth: None,
        chroma: None,
        alpha: false,
        hardware: true,
        audio_from: None,
        audio_offset_seconds: 0.0,
    }
}

/// A full software-encoder set, as a typical Homebrew ffmpeg reports.
fn all_encoders() -> Encoders {
    Encoders {
        ffmpeg: Some("ffmpeg test".into()),
        available: ["libx264", "libx265", "hevc_videotoolbox", "h264_videotoolbox", "libsvtav1", "libvpx-vp9", "prores_ks", "dnxhd", "gif"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

fn problems(s: &ExportSettings, enc: &Encoders) -> Vec<String> {
    validate(s, project(), enc).1.into_iter().map(|p| p.to_string()).collect()
}

#[test]
fn valid_combinations_pass() {
    let enc = all_encoders();
    for (out, codec) in [
        ("a.mp4", Codec::H264),
        ("a.mov", Codec::H265),
        ("a.mkv", Codec::Av1),
        ("a.webm", Codec::Vp9),
        ("a.mov", Codec::ProRes422),
        ("a.mov", Codec::ProRes4444),
        ("a.mov", Codec::DnxhrHq),
        ("a.gif", Codec::Gif),
        ("f_####.png", Codec::Png),
        ("f_%04d.exr", Codec::Exr),
    ] {
        let mut s = settings(out, codec);
        if codec.is_still() {
            s.end = 10;
        }
        let mut p = project();
        if matches!(codec, Codec::DnxhrHq) {
            p = ProjectFormat { width: 1280, height: 720, ..p };
        }
        let (_, probs) = validate(&s, p, &enc);
        assert!(probs.is_empty(), "{codec:?} {out}: {probs:?}");
    }
}

#[test]
fn invalid_combinations_explain_and_suggest() {
    let enc = all_encoders();
    let table: Vec<(ExportSettings, &str)> = vec![
        ({ let mut s = settings("a.mp4", Codec::H264); s.alpha = true; s }, "does not carry alpha"),
        ({ let mut s = settings("a.mkv", Codec::Vp9); s.alpha = true; s }, "only kept in WebM"),
        ({ let mut s = settings("a.mp4", Codec::ProRes4444); s.alpha = false; s }, "cannot be written to Mp4"),
        ({ let mut s = settings("a.webm", Codec::H264); s.alpha = false; s }, "name the output with .mp4, .mov or .mkv"),
        ({ let mut s = settings("a.mp4", Codec::H264); s.width = Some(63); s }, "odd side"),
        ({ let mut s = settings("a.mov", Codec::DnxhrHq); s.width = Some(128); s.height = Some(72); s }, "at least 256x120"),
        ({ let mut s = settings("a.mp4", Codec::H264); s.bit_depth = Some(12); s }, "does not support 12-bit"),
        ({ let mut s = settings("a.mkv", Codec::Av1); s.chroma = Some(Chroma::C444); s }, "does not support 444 chroma"),
        ({ let mut s = settings("a.png", Codec::Png); s.end = 5; s }, "numbered file name"),
        ({ let mut s = settings("a.mp4", Codec::H264); s.end = 0; s }, "is empty"),
        ({ let mut s = settings("a.mp4", Codec::H264); s.end = 99; s }, "outside the project"),
        ({ let mut s = settings("a.xyz", Codec::H264); s.end = 5; s }, "no recognized extension"),
        ({ let mut s = settings("a.jpg", Codec::Jpeg); s.end = 1; s.alpha = true; s }, "use png, tiff, webp or exr"),
        ({ let mut s = settings("a.mov", Codec::ProRes422); s.alpha = true; s }, "use prores_4444"),
    ];
    for (s, needle) in table {
        let p = problems(&s, &enc);
        assert!(p.iter().any(|m| m.contains(needle)), "{:?} {:?}: expected {needle:?} in {p:?}", s.codec, s.output);
        assert!(p.iter().all(|m| m.contains("Fix:")), "every problem suggests a fix: {p:?}");
    }
}

#[test]
fn missing_encoders_and_ffmpeg_are_reported() {
    let no_av1 = Encoders { ffmpeg: Some("x".into()), available: ["libx264".to_string()].into() };
    let p = problems(&settings("a.mkv", Codec::Av1), &no_av1);
    assert!(p.iter().any(|m| m.contains("no installed ffmpeg encoder") && m.contains("libsvtav1")), "{p:?}");
    let none = Encoders::default();
    let p = problems(&settings("a.mp4", Codec::H264), &none);
    assert!(p.iter().any(|m| m.contains("needs ffmpeg")), "{p:?}");
    // Stills need no ffmpeg.
    let mut s = settings("a.png", Codec::Png);
    s.end = 1;
    assert!(problems(&s, &none).is_empty());
}

#[test]
fn hardware_preference_and_fallback() {
    let enc = all_encoders();
    let (r, _) = validate(&settings("a.mp4", Codec::H264), project(), &enc);
    assert_eq!(r.encoder, "h264_videotoolbox");
    let mut s = settings("a.mp4", Codec::H264);
    s.bit_depth = Some(10);
    assert_eq!(validate(&s, project(), &enc).0.encoder, "libx264", "VideoToolbox H.264 is 8-bit only");
    let mut s = settings("a.mp4", Codec::H264);
    s.hardware = false;
    assert_eq!(validate(&s, project(), &enc).0.encoder, "libx264");
}

#[test]
fn sequence_paths_and_frame_rate_plan() {
    assert_eq!(sequence_path(Path::new("out/f_####.png"), 7), Path::new("out/f_0007.png"));
    assert_eq!(sequence_path(Path::new("out/f_%05d.exr"), 42), Path::new("out/f_00042.exr"));
    assert_eq!(sequence_path(Path::new("single.png"), 3), Path::new("single.png"));
    let mut s = settings("a.mp4", Codec::H264);
    s.end = 30;
    s.frame_rate = Some(Rational::new(15, 1));
    let (r, _) = validate(&s, project(), &all_encoders());
    let plan = frame_plan(&r, Rational::new(30, 1));
    assert_eq!(plan.len(), 15);
    assert_eq!(&plan[..3], &[0, 2, 4]);
}

fn gradient(w: u32, h: u32, f: i64) -> Pixels {
    let mut p = Pixels::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            p.data[i] = x as f32 / w as f32;
            p.data[i + 1] = y as f32 / h as f32;
            p.data[i + 2] = (f as f32 / 10.0).fract();
            p.data[i + 3] = 1.0;
        }
    }
    p
}

fn ffprobe(path: &Path, entries: &str) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries", entries, "-of", "default=nw=1"])
        .arg(path)
        .output()
        .expect("ffprobe runs");
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn real_export(codec: Codec, name: &str, hardware: bool) -> Option<String> {
    let enc = Encoders::detect();
    enc.ffmpeg.as_ref()?;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join(name);
    let mut s = settings(out.to_str().unwrap(), codec);
    s.end = 8;
    s.hardware = hardware;
    let (r, probs) = validate(&s, project(), &enc);
    if probs.iter().any(|p| p.message.contains("no installed ffmpeg encoder")) {
        eprintln!("skipping {codec:?}: no encoder");
        return None;
    }
    assert!(probs.is_empty(), "{probs:?}");
    let job = ExportJob::new(8, out.clone());
    let mut frames = |f: i64, _scale: f32, enc: FrameEncoding| {
        assert_eq!(enc, FrameEncoding::Bt709Straight);
        Ok(gradient(64, 36, f))
    };
    run(&r, project(), &mut frames, &job).unwrap();
    assert_eq!(*job.state.lock(), JobState::Done);
    assert_eq!(job.progress(), (8, 8));
    Some(ffprobe(&out, "stream=codec_name,width,height,nb_read_frames,pix_fmt,color_space"))
}

#[test]
fn real_h264_and_h265_exports_probe_correctly() {
    for (codec, name, hw, want) in [
        (Codec::H264, "a.mp4", false, "codec_name=h264"),
        (Codec::H265, "b.mp4", false, "codec_name=hevc"),
        (Codec::H265, "c.mov", true, "codec_name=hevc"),
    ] {
        let Some(info) = real_export(codec, name, hw) else { continue };
        assert!(info.contains(want), "{info}");
        assert!(info.contains("width=64") && info.contains("height=36"), "{info}");
        assert!(info.contains("nb_read_frames=8"), "{info}");
        assert!(info.contains("color_space=bt709"), "{info}");
    }
}

#[test]
fn prores_4444_keeps_alpha() {
    let enc = Encoders::detect();
    if !enc.has("prores_ks") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("a.mov");
    let mut s = settings(out.to_str().unwrap(), Codec::ProRes4444);
    s.end = 3;
    s.alpha = true;
    let (r, probs) = validate(&s, project(), &enc);
    assert!(probs.is_empty(), "{probs:?}");
    let job = ExportJob::new(3, out.clone());
    run(&r, project(), &mut |f, _, _| Ok(gradient(64, 36, f)), &job).unwrap();
    let info = ffprobe(&out, "stream=codec_name,pix_fmt");
    assert!(info.contains("codec_name=prores") && info.contains("yuva444p"), "{info}");
}

#[test]
fn cancel_stops_and_removes_partial_output() {
    let enc = Encoders::detect();
    if !enc.has("libx264") {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("a.mp4");
    let mut s = settings(out.to_str().unwrap(), Codec::H264);
    s.end = 30;
    let (r, _) = validate(&s, project(), &enc);
    let job = ExportJob::new(30, out.clone());
    let j2 = job.clone();
    let result = run(&r, project(), &mut |f, _, _| {
        if f == 5 {
            j2.cancel();
        }
        Ok(gradient(64, 36, f))
    }, &job);
    assert!(result.is_err());
    assert_eq!(*job.state.lock(), JobState::Cancelled);
    assert!(!out.exists(), "partial file removed");
}

#[test]
fn stills_png_sequence_exr_and_jpeg() {
    let dir = tempfile::tempdir().unwrap();
    let enc = Encoders::default();
    // PNG sequence, 16-bit.
    let mut s = settings(dir.path().join("seq_##.png").to_str().unwrap(), Codec::Png);
    s.start = 2;
    s.end = 5;
    s.bit_depth = Some(16);
    let (r, probs) = validate(&s, project(), &enc);
    assert!(probs.is_empty(), "{probs:?}");
    run(&r, project(), &mut |f, _, e| {
        assert_eq!(e, FrameEncoding::SrgbStraight);
        Ok(gradient(64, 36, f))
    }, &ExportJob::new(3, s.output.clone()))
    .unwrap();
    for f in 2..5 {
        let img = image::open(dir.path().join(format!("seq_{f:02}.png"))).unwrap();
        assert_eq!(img.color(), image::ColorType::Rgba16);
        assert_eq!((img.width(), img.height()), (64, 36));
    }
    // EXR: linear, premultiplied, half float; values survive.
    let mut s = settings(dir.path().join("still.exr").to_str().unwrap(), Codec::Exr);
    s.end = 1;
    s.alpha = true;
    let (r, probs) = validate(&s, project(), &enc);
    assert!(probs.is_empty(), "{probs:?}");
    assert_eq!(r.frame_encoding, FrameEncoding::LinearPremultiplied);
    run(&r, project(), &mut |_, _, _| {
        let mut p = Pixels::new(64, 36);
        p.data.chunks_exact_mut(4).for_each(|c| c.copy_from_slice(&[2.5, 0.25, 0.0, 0.5]));
        Ok(p)
    }, &ExportJob::new(1, s.output.clone()))
    .unwrap();
    let img = image::open(dir.path().join("still.exr")).unwrap().to_rgba32f();
    let px = img.get_pixel(3, 3).0;
    assert!((px[0] - 2.5).abs() < 1e-2 && (px[3] - 0.5).abs() < 1e-3, "HDR value kept: {px:?}");
    // JPEG at a different size (resized in-process).
    let mut s = settings(dir.path().join("still.jpg").to_str().unwrap(), Codec::Jpeg);
    s.end = 1;
    s.width = Some(32);
    s.height = Some(18);
    let (r, _) = validate(&s, project(), &enc);
    run(&r, project(), &mut |f, _, _| Ok(gradient(64, 36, f)), &ExportJob::new(1, s.output.clone())).unwrap();
    let img = image::open(dir.path().join("still.jpg")).unwrap();
    assert_eq!((img.width(), img.height()), (32, 18));
}

#[test]
fn ffmpeg_args_tag_bt709_and_scale_with_matrix() {
    let mut s = settings("/tmp/x.mp4", Codec::H264);
    s.hardware = false;
    let (r, _) = validate(&s, project(), &all_encoders());
    let a = ffmpeg_args(&r, 64, 36).join(" ");
    assert!(a.contains("-f rawvideo -pix_fmt rgba64le -s 64x36 -r 30/1 -i -"), "{a}");
    assert!(a.contains("out_color_matrix=bt709:out_range=tv"), "{a}");
    assert!(a.contains("-c:v libx264") && a.contains("-crf"), "{a}");
    assert!(a.contains("-color_primaries bt709"), "{a}");
}
