use std::path::Path;
use std::process::Command;

use kompy_media::video::{VideoDecoder, probe, sequence_path};

fn make_clip(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("clip.mov");
    // Lossless-ish intra-only clip so references match exactly-ish.
    let ok = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=24:duration=2"])
        .args(["-c:v", "prores_ks", "-profile:v", "3"])
        .arg(&path)
        .status()
        .expect("ffmpeg must be installed for video tests");
    assert!(ok.success());
    path
}

/// Reference frame `n` extracted by ffmpeg itself, as 16-bit RGBA.
fn reference(path: &Path, n: u64, dir: &Path) -> image::ImageBuffer<image::Rgba<u16>, Vec<u16>> {
    let out = dir.join(format!("ref{n}.png"));
    let ok = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args(["-vf", &format!("select=eq(n\\,{n}),scale=in_range=auto:out_range=full:in_color_matrix=auto,format=rgba64be")])
        .args(["-frames:v", "1"])
        .arg(&out)
        .status()
        .unwrap();
    assert!(ok.success());
    image::open(&out).unwrap().to_rgba16()
}

fn assert_frame(dec: &mut VideoDecoder, n: u64, path: &Path, dir: &Path) {
    let px = dec.frame(n).unwrap();
    let r = reference(path, n, dir);
    assert_eq!((px.width, px.height), r.dimensions());
    let mut max_err = 0.0f32;
    for (i, v) in r.as_raw().iter().enumerate() {
        max_err = max_err.max((px.data[i] - *v as f32 / 65535.0).abs());
    }
    assert!(max_err < 0.02, "frame {n}: max error {max_err}");
}

#[test]
fn probes_and_decodes_with_seeking() {
    let dir = tempfile::tempdir().unwrap();
    let clip = make_clip(dir.path());
    let info = probe(&clip).unwrap();
    assert_eq!((info.width, info.height), (96, 64));
    assert_eq!(info.fps, (24, 1));
    assert_eq!(info.frames, 48);
    assert!(!info.has_audio);

    let mut dec = VideoDecoder::open(&clip).unwrap();
    // Sequential, then a jump forward, a jump back, and the next frame.
    for n in [0, 1, 2, 10, 40, 5, 6] {
        assert_frame(&mut dec, n, &clip, dir.path());
    }
    // Past the end holds the last frame.
    let last = dec.frame(1000).unwrap();
    let last_ref = dec.frame(47).unwrap();
    assert_eq!(last.data, last_ref.data);
}

#[test]
fn seeks_accurately_in_long_gop_h264() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("gop.mp4");
    let ok = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=96x64:rate=30:duration=3"])
        .args(["-c:v", "libx264", "-g", "30", "-bf", "2", "-crf", "1", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(ok.success());
    let mut dec = VideoDecoder::open(&clip).unwrap();
    for n in [75, 3, 44, 45, 89] {
        assert_frame(&mut dec, n, &clip, dir.path());
    }
}

#[test]
fn sequence_patterns_expand() {
    assert_eq!(sequence_path("shot.%04d.png", 7).unwrap(), "shot.0007.png");
    assert_eq!(sequence_path("shot.%d.png", 12).unwrap(), "shot.12.png");
    assert_eq!(sequence_path("a/shot_####.exr", 3).unwrap(), "a/shot_0003.exr");
    assert!(sequence_path("shot.png", 1).is_err());
}

#[test]
fn stepping_backward_reuses_one_decode_run() {
    let dir = tempfile::tempdir().unwrap();
    let clip = make_clip(dir.path());
    let mut dec = VideoDecoder::open(&clip).unwrap();
    dec.frame(40).unwrap();
    let before = dec.spawns();
    // One frame back at a time, the way a person scrubs backward.
    for n in (20..40).rev() {
        assert_frame(&mut dec, n, &clip, dir.path());
    }
    assert!(dec.spawns() - before <= 2, "20 steps back took {} ffmpeg starts", dec.spawns() - before);
}
