use std::process::Command;

use kompy_media::analysis::analyze_reference;
use kompy_media::video::ffmpeg_bin;

#[test]
fn finds_known_cuts_palette_and_pacing() {
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("ref.mp4");
    // Three shots of 1 s at 30 fps: red, a test pattern, blue.
    let status = Command::new(ffmpeg_bin())
        .args(["-loglevel", "error", "-y"])
        .args(["-f", "lavfi", "-i", "color=c=0xd02020:s=320x180:r=30:d=1"])
        .args(["-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=1"])
        .args(["-f", "lavfi", "-i", "color=c=0x2040d0:s=320x180:r=30:d=1"])
        .args(["-filter_complex", "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]", "-map", "[v]", "-c:v", "libx264"])
        .arg(&clip)
        .status();
    if !status.is_ok_and(|s| s.success()) {
        eprintln!("skipping: ffmpeg with libx264 is not available");
        return;
    }
    let a = analyze_reference(&clip, 0.4).unwrap();
    assert_eq!(a.shots.len(), 3, "{:?}", a.cuts_s);
    for (cut, want) in a.cuts_s.iter().zip([1.0, 2.0]) {
        assert!((cut - want).abs() <= 1.0 / 30.0 + 1e-6, "cut at {cut}, expected {want}");
    }
    assert!((a.average_shot_s - 1.0).abs() < 0.05);
    assert_eq!(a.cuts_per_10s, vec![2]);
    // The red shot's top color is red; the blue shot's is blue.
    let top = |i: usize| a.shots[i].palette[0].hex.clone();
    let rgb = |h: &str| (u8::from_str_radix(&h[1..3], 16).unwrap(), u8::from_str_radix(&h[3..5], 16).unwrap(), u8::from_str_radix(&h[5..7], 16).unwrap());
    let (r, g, b) = rgb(&top(0));
    assert!(r > 150 && g < 80 && b < 80, "red shot palette {}", top(0));
    let (r, _, b) = rgb(&top(2));
    assert!(b > 150 && r < 80, "blue shot palette {}", top(2));
    assert!(a.shots[0].saturation > 0.6);
    assert_eq!(a.shots[0].scale_change, "steady");
}
