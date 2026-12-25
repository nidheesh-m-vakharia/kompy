//! The brief's "Done when" scenario, end to end over MCP: from an empty
//! project an agent builds a title animation (text over video, an animated
//! mask, a glow), inspects rendered frames, catches and corrects a mistake,
//! and exports H.265. A person then undoes the agent's last change in the
//! same live session and reopens the saved project.
//!
//! Needs ffmpeg/ffprobe and a GPU; skips with a message when either is missing.

use std::path::Path;
use std::process::Command as Proc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use kompy_agent::KompyServer;
use kompy_core::{Actor, Param, Session, SharedSession, Value};
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock, Implementation};
use rmcp::service::RunningService;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{Value as Json, json};

#[derive(Clone)]
struct Agent;

impl ClientHandler for Agent {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("acceptance-agent", "1.0"))
    }
}

struct Ctx {
    client: RunningService<RoleClient, Agent>,
    session: SharedSession,
}

impl Ctx {
    async fn call(&self, tool: &'static str, args: Json) -> CallToolResult {
        let p = CallToolRequestParams::new(tool).with_arguments(args.as_object().cloned().unwrap_or_default());
        self.client.call_tool(p).await.unwrap()
    }

    /// Calls a tool and fails the test (with the server's message) on error.
    async fn ok(&self, tool: &'static str, args: Json) -> String {
        let r = self.call(tool, args.clone()).await;
        let t = text(&r);
        assert!(r.is_error != Some(true), "{tool} {args} failed: {t}");
        t
    }

    /// render_frame, decoded: sRGB-encoded straight RGBA, 8 bits.
    async fn frame(&self, node: &str, frame: i64) -> image::RgbaImage {
        let r = self.call("render_frame", json!({"node": node, "frame": frame, "scale": 0.25})).await;
        assert!(r.is_error != Some(true), "render_frame {node}@{frame}: {}", text(&r));
        let img = r
            .content
            .iter()
            .find_map(|c| match c {
                ContentBlock::Image(i) => Some(i.clone()),
                _ => None,
            })
            .expect("render_frame returns an image");
        let png = base64::engine::general_purpose::STANDARD.decode(&img.data).unwrap();
        image::load_from_memory(&png).unwrap().to_rgba8()
    }
}

fn text(r: &CallToolResult) -> String {
    r.content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Fraction of pixels whose luma (0..1, display-encoded) is above `t`.
fn bright(img: &image::RgbaImage, t: f32) -> f32 {
    let n = img
        .pixels()
        .filter(|p| {
            let [r, g, b, _] = p.0.map(|v| v as f32 / 255.0);
            0.2126 * r + 0.7152 * g + 0.0722 * b > t
        })
        .count();
    n as f32 / (img.width() * img.height()) as f32
}

fn have(bin: &str) -> bool {
    Proc::new(bin).arg("-version").output().is_ok_and(|o| o.status.success())
}

fn ffprobe(path: &Path, entry: &str) -> String {
    let out = Proc::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries"])
        .arg(format!("stream={entry}"))
        .args(["-of", "default=nw=1:nk=1"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_builds_title_animation_and_exports_h265() {
    if !have("ffmpeg") || !have("ffprobe") {
        eprintln!("SKIP: ffmpeg/ffprobe not found; the acceptance scenario needs them");
        return;
    }
    let Ok(gpu) = kompy_render::Gpu::headless() else {
        eprintln!("SKIP: no GPU adapter; the acceptance scenario needs one");
        return;
    };
    let render = kompy_agent::gpu_render_fn(gpu).unwrap();
    let catalog = Arc::new(kompy_render::kinds::catalog_of(&kompy_render::kinds::load_kinds().unwrap()));

    // An empty project folder with a one-second dark clip in it.
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("title.kompy");
    std::fs::create_dir_all(dir.join("media")).unwrap();
    let status = Proc::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=0x182030:s=640x360:r=30:d=1", "-pix_fmt", "yuv420p", "-c:v", "libx264"])
        .arg(dir.join("media/plate.mp4"))
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg could not make the test clip");
    let mut s = Session::with_project(catalog.clone(), Default::default(), Some(dir.clone()));
    s.save(None).unwrap();
    let session = s.into_shared();

    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server = KompyServer::new(session.clone(), render);
    tokio::spawn(async move {
        server.serve(server_io).await.unwrap().waiting().await.unwrap();
    });
    let ctx = Ctx { client: Agent.serve(client_io).await.unwrap(), session: session.clone() };

    // Build the graph as one atomic batch.
    ctx.ok(
        "apply_batch",
        json!({"commands": [
            {"op": "add_node", "kind": "video", "id": "plate", "params": {"file": "media/plate.mp4"}},
            {"op": "add_node", "kind": "text", "id": "title", "params": {"text": "KOMPY", "font_size": 300}},
            {"op": "add_node", "kind": "ellipse_mask", "id": "reveal", "params": {"feather": 60}},
            {"op": "add_node", "kind": "matte", "id": "masked", "inputs": {"source": "title", "matte": "reveal"}},
            {"op": "add_node", "kind": "glow", "id": "glow", "params": {"radius": 40}, "inputs": {"source": "masked"}},
            {"op": "add_node", "kind": "merge", "id": "final", "inputs": {"background": "plate", "foreground": "glow"}}
        ]}),
    )
    .await;
    // The mask opens from nothing to the full frame over the first second.
    ctx.ok(
        "set_keyframes",
        json!({"node": "reveal", "param": "dimensions", "keys": [
            {"frame": 0, "value": [1, 1], "interp": "bezier"},
            {"frame": 29, "value": [3600, 3600]}
        ]}),
    )
    .await;

    // Inspect: closed mask hides the title; open mask shows it.
    let closed = ctx.frame("final", 0).await;
    let open = ctx.frame("final", 29).await;
    let (b_closed, b_open) = (bright(&closed, 0.85), bright(&open, 0.85));
    eprintln!("bright text pixels: frame 0 {b_closed:.4}, frame 29 {b_open:.4}");
    assert!(b_closed < 0.001, "mask closed at frame 0, but {b_closed} of the frame is bright");
    assert!(b_open > 0.02, "mask open at frame 29, but only {b_open} of the frame is bright");

    // A deliberate mistake: a glow twenty times too strong.
    ctx.ok("set_params", json!({"node": "glow", "params": {"intensity": 20}})).await;
    let text_only = bright(&ctx.frame("masked", 29).await, 0.35);
    let blown = bright(&ctx.frame("final", 29).await, 0.35);
    eprintln!("lit area at frame 29: text {text_only:.4}, glow x20 {blown:.4} ({:.1}x)", blown / text_only);
    assert!(blown > 2.5 * text_only, "the over-strong glow should be obvious in the frame");

    // Detected from the frame: undo it, then verify the glow is sane but present.
    ctx.ok("undo", json!({})).await;
    let fixed = bright(&ctx.frame("final", 29).await, 0.35);
    eprintln!("lit area after the fix: {fixed:.4} ({:.2}x the bare text)", fixed / text_only);
    assert!(fixed > text_only * 1.02, "glow should widen the lit area: {fixed} vs {text_only}");
    assert!(fixed < blown * 0.8, "undo should remove the blow-out: {fixed} vs {blown}");

    // The agent's last edit, which the person will undo.
    ctx.ok("set_params", json!({"node": "glow", "params": {"radius": 55}})).await;

    // Export H.265 (frames 0..30 at the clip's size) and wait for it.
    let started = ctx
        .ok(
            "export_start",
            json!({"node": "final", "output": "renders/title.mp4", "codec": "h265", "start": 0, "end": 30, "width": 640, "height": 360}),
        )
        .await;
    let job = serde_json::from_str::<Json>(&started).unwrap()["job_id"].as_u64().unwrap();
    let t0 = Instant::now();
    loop {
        let st: Json = serde_json::from_str(&ctx.ok("export_status", json!({"job_id": job})).await).unwrap();
        match &st["state"] {
            Json::String(s) if s == "running" => {}
            Json::String(s) if s == "done" => break,
            other => panic!("export ended as {other}: {st}"),
        }
        assert!(t0.elapsed() < Duration::from_secs(120), "export timed out: {st}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let out = dir.join("renders/title.mp4");
    let (codec, frames, w, h) = (
        ffprobe(&out, "codec_name"),
        ffprobe(&out, "nb_read_frames"),
        ffprobe(&out, "width"),
        ffprobe(&out, "height"),
    );
    eprintln!("export: {codec}, {frames} frames, {w}x{h}, {:?}", t0.elapsed());
    assert_eq!((codec.as_str(), frames.as_str(), w.as_str(), h.as_str()), ("hevc", "30", "640", "360"));

    ctx.ok("save_project", json!({})).await;

    // The person, in the same live session: the agent's edits are attributed,
    // and undo reverts the agent's last change.
    {
        let mut s = session.lock();
        let hist = s.history();
        assert!(hist.iter().all(|h| h.actor == Actor::Agent("acceptance-agent".into())), "every edit is the agent's");
        assert_eq!(s.project().nodes["glow"].params["radius"], Param::Static(Value::Number(55.0)));
        let label = s.undo(Actor::User).expect("there is an agent edit to undo");
        assert_eq!(s.project().nodes["glow"].params["radius"], Param::Static(Value::Number(40.0)), "undid {label}");
    }

    // Reopening the saved project gives the agent's work back.
    let reopened = Session::open(catalog, &dir).unwrap();
    let p = reopened.project();
    assert_eq!(p.nodes.len(), 6);
    assert_eq!(p.nodes["plate"].params["file"], Param::Static(Value::String("media/plate.mp4".into())));
    assert_eq!(p.nodes["reveal"].params["dimensions"].keys().len(), 2, "the mask animation survives the round trip");
    assert_eq!(p.nodes["glow"].params["radius"], Param::Static(Value::Number(55.0)), "saved before the person's undo");
    drop(ctx.client);
}
