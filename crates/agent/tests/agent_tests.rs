//! Drives the MCP server in-process over a duplex pipe with a real rmcp client.

use std::sync::Arc;

use base64::Engine;
use kompy_agent::{KompyServer, RenderFn, RenderJob};
use kompy_core::{Actor, Session, SharedSession};
use kompy_media::encode::FrameEncoding;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock, Implementation};
use rmcp::service::RunningService;
use rmcp::{ClientHandler, RoleClient, ServiceExt};
use serde_json::{Value as Json, json};

#[derive(Clone)]
struct TestClient;

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("test-agent", "1.0"))
    }
}

fn render_fn() -> (RenderFn, Arc<kompy_core::Catalog>) {
    let gpu = Gpu::headless().expect("GPU");
    let renderer = Renderer::new(gpu.clone()).unwrap();
    let catalog = renderer.catalog().clone();
    let readback = Readback::new(&gpu);
    let state = std::sync::Mutex::new((renderer, readback));
    let f: RenderFn = Arc::new(move |job: RenderJob| {
        let mut st = state.lock().unwrap();
        let (r, rb) = &mut *st;
        let out = r.render(&RenderRequest { project: &job.project, dir: job.dir.as_deref(), node: &job.node, frame: job.frame, scale: job.scale })?;
        let enc = match job.encoding {
            FrameEncoding::SrgbStraight => Encoding::SrgbStraight,
            FrameEncoding::Bt709Straight => Encoding::Bt709Straight,
            FrameEncoding::LinearPremultiplied => Encoding::LinearPremultiplied,
        };
        rb.read(r.gpu(), &out.tex, enc)
    });
    (f, catalog)
}

struct Harness {
    client: RunningService<RoleClient, TestClient>,
    session: SharedSession,
    _dir: tempfile::TempDir,
}

async fn start() -> Harness {
    let (render, catalog) = render_fn();
    let dir = tempfile::tempdir().unwrap();
    let mut s = Session::with_project(catalog, Default::default(), Some(dir.path().to_path_buf()));
    s.apply(
        kompy_core::Command::SetSettings { settings: kompy_core::Settings { width: 64, height: 36, duration: 10, ..Default::default() } },
        Actor::User,
    )
    .unwrap();
    s.save(None).unwrap();
    let session = s.into_shared();
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let server = KompyServer::new(session.clone(), render);
    tokio::spawn(async move {
        server.serve(server_io).await.unwrap().waiting().await.unwrap();
    });
    let client = TestClient.serve(client_io).await.unwrap();
    Harness { client, session, _dir: dir }
}

async fn call(h: &Harness, tool: &'static str, args: Json) -> CallToolResult {
    let p = CallToolRequestParams::new(tool).with_arguments(args.as_object().cloned().unwrap_or_default());
    h.client.call_tool(p).await.unwrap()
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

fn is_err(r: &CallToolResult) -> bool {
    r.is_error == Some(true)
}

fn image_of(r: &CallToolResult) -> image::RgbaImage {
    let img = r
        .content
        .iter()
        .find_map(|c| match c {
            ContentBlock::Image(i) => Some(i.clone()),
            _ => None,
        })
        .expect("image content");
    let png = base64::engine::general_purpose::STANDARD.decode(&img.data).unwrap();
    image::load_from_memory(&png).unwrap().to_rgba8()
}

#[tokio::test(flavor = "multi_thread")]
async fn frames_by_time_regions_sheets_and_checks() {
    let h = start().await;
    assert!(!is_err(&call(&h, "add_node", json!({"kind": "solid", "id": "bg", "params": {"color": [0.0, 1.0, 0.0, 1.0]}})).await));
    h.session.lock().apply(kompy_core::Command::SetMarker { name: "hit".into(), frame: 6, note: None }, Actor::User).unwrap();

    // Time as a marker; a region at full resolution.
    let r = call(&h, "render_frame", json!({"node": "bg", "marker": "hit", "region": {"x": 8, "y": 4, "w": 16, "h": 8}})).await;
    assert!(!is_err(&r) && text(&r).contains("frame 6"), "{}", text(&r));
    assert_eq!(image_of(&r).dimensions(), (16, 8));
    let r = call(&h, "render_frame", json!({"node": "bg", "marker": "nope"})).await;
    assert!(is_err(&r) && text(&r).contains("markers: hit"), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"node": "bg", "time": 0.2})).await;
    assert!(text(&r).contains("frame 6"), "{}", text(&r));

    let r = call(&h, "contact_sheet", json!({"node": "bg", "step": 3, "columns": 2, "thumb_width": 32})).await;
    assert!(!is_err(&r) && text(&r).contains("4 cells"), "{}", text(&r));

    let r = call(&h, "check", json!({"node": "bg"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(v["frames_checked"], json!(10));
    assert!(v["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "blank"), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_tools_with_schemas() {
    let h = start().await;
    let tools = h.client.list_all_tools().await.unwrap();
    let names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    for want in [
        "get_project", "get_node", "get_timeline", "list_node_kinds", "add_node", "delete_node", "connect", "disconnect",
        "set_params", "set_keyframes", "delete_keyframes", "set_time_range", "set_mask_path", "apply_batch", "undo", "redo",
        "render_frame", "export_start", "export_status", "export_cancel", "list_encoders", "save_project",
    ] {
        assert!(names.iter().any(|n| n == want), "missing tool {want}; have {names:?}");
    }
    let r = call(&h, "list_node_kinds", json!({"kind": "blur"})).await;
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(v["params"]["properties"]["radius"]["maximum"], json!(500.0));
    assert_eq!(v["inputs"][0]["name"], json!("source"));
}

#[tokio::test(flavor = "multi_thread")]
async fn layouts_overrides_and_characters() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "bg"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_layout", json!({"name": "vertical"})).await;
    assert!(is_err(&r) && text(&r).contains("create"), "{}", text(&r));
    let r = call(&h, "set_layout", json!({"name": "vertical", "create": [36, 64]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_override", json!({"node": "bg", "layout": "vertical", "param": "color", "value": [0.0, 1.0, 0.0, 1.0]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "list_layouts", json!({})).await;
    assert!(text(&r).contains("\"active\": \"vertical\"") && text(&r).contains("color"), "{}", text(&r));
    // Renders follow the requested (or active) layout's size and overrides.
    for (layout, dims, px) in [("vertical", (36, 64), [0u8, 255, 0, 255]), ("base", (64, 36), [188, 188, 188, 255])] {
        let r = call(&h, "render_frame", json!({"node": "bg", "scale": 1.0, "layout": layout})).await;
        assert!(!is_err(&r), "{}", text(&r));
        let img = r.content.iter().find_map(|c| match c {
            ContentBlock::Image(i) => Some(i.clone()),
            _ => None,
        });
        let png = base64::engine::general_purpose::STANDARD.decode(&img.unwrap().data).unwrap();
        let d = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(d.dimensions(), dims, "{layout}");
        assert_eq!(d.get_pixel(5, 5).0, px, "{layout}");
    }
    let r = call(&h, "clear_override", json!({"node": "bg", "layout": "vertical", "param": "color"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    // Character introspection.
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/sample_character.svg"), dir.join("hero.svg")).unwrap();
    let r = call(&h, "add_node", json!({"kind": "character", "id": "hero", "params": {"file": "hero.svg"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "get_character", json!({"node": "hero"})).await;
    let t = text(&r);
    assert!(!is_err(&r) && t.contains("wave") && t.contains("hand_r") && t.contains("\"o\""), "{t}");
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_are_attributed_undoable_and_render() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "bg", "params": {"color": [1.0, 0.0, 0.0, 1.0]}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "blur", "name": "Soft", "position": [0, 140], "inputs": {"source": "bg"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    // Attributed to the client's name from initialize.
    let hist = h.session.lock().history();
    assert!(hist.iter().skip(1).all(|e| e.actor == Actor::Agent("test-agent".into())), "{hist:?}");

    // render_frame returns a PNG of the requested node.
    let r = call(&h, "render_frame", json!({"node": "Soft", "scale": 1.0})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let img = r.content.iter().find_map(|c| match c {
        ContentBlock::Image(i) => Some(i.clone()),
        _ => None,
    });
    let img = img.expect("image content");
    assert_eq!(img.mime_type, "image/png");
    let png = base64::engine::general_purpose::STANDARD.decode(&img.data).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(decoded.dimensions(), (64, 36));
    assert_eq!(decoded.get_pixel(32, 18).0, [255, 0, 0, 255]);

    // Default node: no viewer, so the bottom-most node (the blur).
    let r = call(&h, "render_frame", json!({})).await;
    assert!(!is_err(&r) && text(&r).contains("node n_"), "{}", text(&r));

    // The person can undo the agent's edit.
    h.session.lock().undo(Actor::User);
    assert!(h.session.lock().project().find("Soft").is_none());
    let r = call(&h, "redo", json!({})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert!(h.session.lock().project().find("Soft").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_say_what_is_valid() {
    let h = start().await;
    call(&h, "add_node", json!({"kind": "blur", "id": "b"})).await;
    let r = call(&h, "set_params", json!({"node": "b", "params": {"radius": 9000}})).await;
    assert!(is_err(&r) && text(&r).contains("in [0, 500]"), "{}", text(&r));
    let r = call(&h, "connect", json!({"from": "b", "to": "b", "port": "src"})).await;
    assert!(is_err(&r) && text(&r).contains("has inputs: source"), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "nope"})).await;
    assert!(is_err(&r) && text(&r).contains("valid kinds:"), "{}", text(&r));
    let r = call(&h, "set_keyframes", json!({"node": "b", "param": "radius", "keys": [{"frame": 1, "value": 3, "interp": "wobbly"}]})).await;
    assert!(is_err(&r) && text(&r).contains("use hold, linear, bezier or spring"), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"frame": 99})).await;
    assert!(is_err(&r) && text(&r).contains("outside the project (0..=9"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_is_atomic_and_one_undo_step() {
    let h = start().await;
    let before = h.session.lock().history().len();
    let r = call(
        &h,
        "apply_batch",
        json!({"commands": [
            {"op": "add_node", "kind": "solid", "id": "a"},
            {"op": "add_node", "kind": "blur", "id": "b", "inputs": {"source": "a"}},
            {"op": "set_param", "node": "b", "param": "radius", "value": -1}
        ]}),
    )
    .await;
    assert!(is_err(&r) && text(&r).contains("batch command 2"), "{}", text(&r));
    assert!(h.session.lock().project().nodes.is_empty(), "nothing applied");
    let r = call(
        &h,
        "apply_batch",
        json!({"commands": [
            {"op": "add_node", "kind": "solid", "id": "a"},
            {"op": "add_node", "kind": "blur", "id": "b", "inputs": {"source": "a"}},
            {"op": "set_keyframe", "node": "b", "param": "radius", "frame": 0, "value": 0},
            {"op": "set_keyframe", "node": "b", "param": "radius", "frame": 9, "value": 30}
        ]}),
    )
    .await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(h.session.lock().history().len(), before + 1);
    let r = call(&h, "get_timeline", json!({})).await;
    assert!(text(&r).contains("\"radius\""), "{}", text(&r));
    let r = call(&h, "undo", json!({})).await;
    assert!(!is_err(&r));
    assert!(h.session.lock().project().nodes.is_empty());
    let r = call(&h, "apply_batch", json!({"commands": [{"kind": "solid"}]})).await;
    assert!(is_err(&r) && text(&r).contains("missing \"op\""), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn agent_file_access_is_restricted_to_project_and_approved_paths() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "image", "params": {"file": "/etc/hosts"}})).await;
    assert!(is_err(&r) && text(&r).contains("not allowed") && text(&r).contains("approve"), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "image", "id": "i", "params": {"file": "media/plate.png"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "apply_batch", json!({"commands": [{"op": "set_param", "node": "i", "param": "file", "value": "../../outside.png"}]})).await;
    assert!(is_err(&r) && text(&r).contains("not allowed"), "{}", text(&r));
    let r = call(&h, "export_start", json!({"output": "/tmp/kompy_agent_escape.mp4", "codec": "h264"})).await;
    assert!(is_err(&r) && text(&r).contains("not allowed"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn export_validates_then_runs() {
    let h = start().await;
    call(&h, "add_node", json!({"kind": "solid", "id": "s", "params": {"color": [0.2, 0.4, 0.8, 1.0]}})).await;
    let r = call(&h, "export_start", json!({"output": "out.mp4", "codec": "h264", "alpha": true})).await;
    assert!(is_err(&r) && text(&r).contains("does not carry alpha") && text(&r).contains("Fix:"), "{}", text(&r));
    let r = call(&h, "export_start", json!({"output": "out_####.png", "codec": "png", "end": 3})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    let id = v["job_id"].as_u64().unwrap();
    for _ in 0..200 {
        let r = call(&h, "export_status", json!({"job_id": id})).await;
        let v: Json = serde_json::from_str(&text(&r)).unwrap();
        if v["state"] != json!("running") {
            assert_eq!(v["state"], json!("done"), "{v}");
            assert_eq!(v["frames_done"], json!(3));
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    for f in 0..3 {
        assert!(dir.join(format!("out_{f:04}.png")).exists());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn markers_comments_locks_and_versions() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_keyframes", json!({"node": "s", "param": "color", "keys": [{"frame": 1, "value": [1,0,0,1]}, {"frame": 8, "value": [0,1,0,1]}]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "move_marker", json!({"name": "hit", "seconds": 0.1})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(h.session.lock().project().marker_frame("hit"), Some(3));
    let r = call(&h, "attach_keyframe", json!({"node": "s", "param": "color", "frame": 1, "marker": "hit"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "move_marker", json!({"name": "hit", "frame": 5})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let frames: Vec<i64> = h.session.lock().project().nodes["s"].params["color"].keys().iter().map(|k| k.frame).collect();
    assert_eq!(frames, vec![5, 8]);

    // The person comments and locks; the agent reads notes and cannot unlock.
    {
        let mut s = h.session.lock();
        s.apply(kompy_core::Command::AddComment { id: Some("c1".into()), frame: 4, node: Some("s".into()), text: "too red".into(), author: String::new() }, Actor::User).unwrap();
        s.apply(kompy_core::Command::SetLock { node: "s".into(), locked: true }, Actor::User).unwrap();
    }
    let r = call(&h, "list_comments", json!({})).await;
    assert!(text(&r).contains("too red") && text(&r).contains("\"node_name\""), "{}", text(&r));
    let r = call(&h, "set_params", json!({"node": "s", "params": {"color": [0,0,1,1]}})).await;
    assert!(is_err(&r) && text(&r).contains("locked by the person"), "{}", text(&r));
    let r = call(&h, "resolve_comment", json!({"id": "c1", "text": "left it: node is locked"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert!(h.session.lock().project().comments[0].resolved);

    // Versions.
    let r = call(&h, "save_version", json!({"name": "a"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    h.session.lock().apply(kompy_core::Command::SetLock { node: "s".into(), locked: false }, Actor::User).unwrap();
    call(&h, "delete_node", json!({"node": "s"})).await;
    let r = call(&h, "list_versions", json!({})).await;
    assert!(text(&r).contains("\"added\"") && text(&r).contains("s (Solid)"), "{}", text(&r));
    let r = call(&h, "restore_version", json!({"name": "a"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert!(h.session.lock().project().nodes.contains_key("s"));
}

#[tokio::test(flavor = "multi_thread")]
async fn audio_tools_add_edit_check_and_clean() {
    let ok = std::process::Command::new(kompy_media::video::ffmpeg_bin()).arg("-version").output().is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped: ffmpeg not found");
        return;
    }
    let h = start().await;
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    std::fs::create_dir_all(dir.join("media")).unwrap();
    for (f, src) in [("media/vo.wav", "anoisesrc=c=pink:a=0.3:r=48000:seed=3,tremolo=f=4:d=0.6"), ("media/bed.wav", "sine=f=220:sample_rate=48000,volume=2")] {
        let st = std::process::Command::new(kompy_media::video::ffmpeg_bin())
            .args(["-loglevel", "error", "-y", "-f", "lavfi", "-i", src, "-t", "1", "-ac", "1"])
            .arg(dir.join(f))
            .status()
            .unwrap();
        assert!(st.success());
    }
    let tools: Vec<String> = h.client.list_all_tools().await.unwrap().into_iter().map(|t| t.name.to_string()).collect();
    for t in ["add_audio", "set_audio", "remove_audio", "list_audio", "clean_voice", "check_audio", "transcribe"] {
        assert!(tools.iter().any(|n| n == t), "{t} is listed");
    }
    let r = call(&h, "add_audio", json!({"file": "media/bed.wav", "role": "music", "name": "bed"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_audio", json!({"file": "media/vo.wav", "role": "voice", "name": "line_01", "start": 3})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_audio", json!({"file": "/etc/hosts"})).await;
    assert!(is_err(&r), "outside file refused: {}", text(&r));
    let r = call(&h, "set_audio", json!({"clip": "line_01", "patch": {"volume": 3}})).await;
    assert!(is_err(&r) && text(&r).contains("gain_db"), "{}", text(&r));
    let r = call(&h, "set_audio", json!({"clip": "line_01", "patch": {"gain_db": -2, "fade_in": 0.02}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let listed: Json = serde_json::from_str(&text(&call(&h, "list_audio", json!({})).await)).unwrap();
    assert_eq!(listed["clips"][1]["gain_db"], json!(-2.0));
    assert!((listed["clips"][1]["length_seconds"].as_f64().unwrap() - 1.0).abs() < 0.05);

    let report: Json = serde_json::from_str(&text(&call(&h, "check_audio", json!({"target_lufs": -23})).await)).unwrap();
    eprintln!("check_audio: {}", serde_json::to_string_pretty(&report).unwrap());
    assert!(report["loudness"]["integrated_lufs"].as_f64().is_some());
    assert!(report["issues"].as_array().unwrap().iter().all(|i| i["time_s"].is_number() && i["fix"].is_string()));

    let r = call(&h, "clean_voice", json!({"clip": "line_01"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(h.session.lock().project().audio[1].file, "media/vo_clean.wav");
    assert!(dir.join("media/vo.wav").exists(), "original kept");
    h.session.lock().undo(Actor::User);
    assert_eq!(h.session.lock().project().audio[1].file, "media/vo.wav", "clean-up is undoable");
}

#[tokio::test(flavor = "multi_thread")]
async fn set_keyframes_accepts_spring_easing() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "transform", "id": "t", "inputs": {"source": "s"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_keyframes", json!({"node": "t", "param": "rotate", "keys": [{"frame": 0, "value": 0, "interp": "spring", "ease": [0.5, 0, 0, 0]}, {"frame": 10, "value": 90}]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_keyframes", json!({"node": "t", "param": "rotate", "keys": [{"frame": 0, "value": 0, "interp": "wobble"}]})).await;
    assert!(is_err(&r) && text(&r).contains("spring"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn expressions_are_checked_applied_reported_and_cleared() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "transform", "id": "t", "name": "Spinner", "inputs": {"source": "s"}})).await;
    assert!(!is_err(&r), "{}", text(&r));

    let r = call(&h, "set_expression", json!({"node": "Spinner", "param": "rotate", "expr": "time * 90"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "get_node", json!({"node": "t"})).await;
    let t = text(&r);
    assert!(t.contains("\"expr\": \"time * 90\"") && t.contains("\"resolved\""), "{t}");

    // A syntax error says where and shows valid examples; nothing changes.
    let r = call(&h, "set_expression", json!({"node": "t", "param": "rotate", "expr": "value +* 2"})).await;
    assert!(is_err(&r) && text(&r).contains("does not parse at line 1") && text(&r).contains("examples:"), "{}", text(&r));
    // A wrong result type is caught before anything is applied.
    let r = call(&h, "set_expression", json!({"node": "t", "param": "rotate", "expr": "[1, 2]"})).await;
    assert!(is_err(&r) && text(&r).contains("must return a number") && text(&r).contains("nothing was changed"), "{}", text(&r));
    assert_eq!(h.session.lock().project().nodes["t"].params["rotate"].expression(), Some("time * 90"));

    let r = call(&h, "get_timeline", json!({})).await;
    assert!(text(&r).contains("\"rotate\": \"time * 90\""), "{}", text(&r));
    let r = call(&h, "clear_expression", json!({"node": "t", "param": "rotate"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert!(h.session.lock().project().nodes["t"].params["rotate"].expression().is_none());
    // Undo brings it back (it is an ordinary edit).
    h.session.lock().undo(kompy_core::Actor::User);
    assert_eq!(h.session.lock().project().nodes["t"].params["rotate"].expression(), Some("time * 90"));
}

#[tokio::test(flavor = "multi_thread")]
async fn effect_files_create_render_update() {
    let h = start().await;
    let r = call(&h, "list_effects", json!({})).await;
    assert!(!is_err(&r) && text(&r).contains("fx.plasma"), "{}", text(&r));

    let code = "// @kompy name=\"Agent Pulse\" category=\"Stylize\" inputs=0\n// @param color tint = [0, 1, 0, 1]\n\
                void mainImage(out vec4 fragColor, in vec2 fragCoord) { fragColor = vec4(tint.rgb, 1.0); }\n";
    let r = call(&h, "create_effect", json!({"name": "Agent Pulse", "code": code})).await;
    assert!(!is_err(&r) && text(&r).contains("\"compiles\": true") && text(&r).contains("fx.agent_pulse"), "{}", text(&r));
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    assert!(dir.join("effects/agent_pulse.glsl").exists());

    let r = call(&h, "add_node", json!({"kind": "fx.agent_pulse", "id": "p"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"node": "p", "frame": 0})).await;
    assert!(!is_err(&r) && r.content.iter().any(|c| c.as_image().is_some()), "{}", text(&r));

    // A broken update comes back with the file line.
    let bad = code.replace("tint.rgb", "tnt.rgb");
    let r = call(&h, "update_effect", json!({"effect": "agent_pulse", "code": bad})).await;
    assert!(!is_err(&r) && text(&r).contains("\"compiles\": false") && text(&r).contains("\"line\": 3"), "{}", text(&r));
    let r = call(&h, "update_effect", json!({"effect": "fx.plasma", "code": code})).await;
    assert!(is_err(&r) && text(&r).contains("read-only"), "{}", text(&r));
    let r = call(&h, "get_effect_source", json!({"effect": "fx.agent_pulse"})).await;
    assert!(text(&r).contains("tnt.rgb"), "{}", text(&r));
    kompy_render::fx::registry().set_project_dir(None);
}

#[tokio::test(flavor = "multi_thread")]
async fn stacks_take_layers_and_nest_through_strips() {
    let h = start().await;
    let r = call(&h, "list_node_kinds", json!({})).await;
    assert!(text(&r).contains("\"variadic\": true"), "stack layers are listed as variadic");
    for (kind, id) in [("solid", "bg"), ("strip", "bg_strip"), ("stack", "shot"), ("strip", "shot_strip"), ("stack", "main")] {
        let r = call(&h, "add_node", json!({"kind": kind, "id": id})).await;
        assert!(!is_err(&r), "{}", text(&r));
    }
    for (from, to, port) in [("bg", "bg_strip", "source"), ("bg_strip", "shot", "layers"), ("shot", "shot_strip", "source"), ("shot_strip", "main", "layers")] {
        let r = call(&h, "connect", json!({"from": from, "to": to, "port": port})).await;
        assert!(!is_err(&r), "{}", text(&r));
    }
    let r = call(&h, "connect", json!({"from": "bg", "to": "main", "port": "layers"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let inputs: Vec<String> = h.session.lock().project().nodes["main"].inputs.keys().cloned().collect();
    assert_eq!(inputs, ["layers.0", "layers.1"]);
    let r = call(&h, "connect", json!({"from": "bg", "to": "main", "port": "layerz"})).await;
    assert!(is_err(&r) && text(&r).contains("layers (layers.0, layers.1, ...)"), "{}", text(&r));
    // Move the shot: its whole range shifts, nothing inside changes.
    let r = call(&h, "set_time_range", json!({"node": "shot_strip", "start": 3, "end": 9, "offset": 3})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"node": "main", "frame": 5})).await;
    assert!(!is_err(&r) && r.content.iter().any(|c| c.as_image().is_some()), "{}", text(&r));
    assert_eq!(h.session.lock().project().nodes["bg_strip"].time, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_takes_single_tool_shapes_partial_settings_and_rejects_unknown_fields() {
    let h = start().await;
    let height = h.session.lock().project().settings.height;
    let r = call(&h, "apply_batch", json!({"commands": [
        {"op": "set_settings", "settings": {"duration": 450, "width": 1000}},
        {"op": "add_node", "kind": "solid", "id": "s"},
        {"op": "set_time_range", "node": "s", "start": 10, "end": 78},
    ]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    {
        let s = h.session.lock();
        let p = s.project();
        assert_eq!((p.settings.duration, p.settings.width, p.settings.height), (450, 1000, height), "left-out settings keep their values");
        assert_eq!(p.nodes["s"].time, Some(kompy_core::TimeRange { start: 10, end: 78, offset: 0 }));
    }
    // The core shape still works, and neither shape clears.
    let r = call(&h, "apply_batch", json!({"commands": [{"op": "set_time_range", "node": "s", "time": {"start": 1, "end": 2, "offset": 0}}]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "apply_batch", json!({"commands": [{"op": "set_time_range", "node": "s"}]})).await;
    assert!(!is_err(&r) && h.session.lock().project().nodes["s"].time.is_none(), "{}", text(&r));
    // A mistyped field fails loudly and nothing is applied.
    let r = call(&h, "apply_batch", json!({"commands": [
        {"op": "rename_node", "node": "s", "name": "Paper"},
        {"op": "move_node", "node": "s", "positon": [1, 2]},
    ]})).await;
    assert!(is_err(&r) && text(&r).contains("missing field `position`") && text(&r).contains("given: node, positon"), "{}", text(&r));
    // An extra field next to complete ones is named too.
    let r = call(&h, "apply_batch", json!({"commands": [{"op": "move_node", "node": "s", "position": [1, 2], "snap": true}]})).await;
    assert!(is_err(&r) && text(&r).contains("no field \"snap\"") && text(&r).contains("its fields: node, position"), "{}", text(&r));
    assert_eq!(h.session.lock().project().nodes["s"].name, "Solid");
    let r = call(&h, "apply_batch", json!({"commands": [{"op": "frobnicate"}]})).await;
    assert!(is_err(&r) && text(&r).contains("unknown op"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn fonts_are_listed_measured_and_unknown_ones_warned_about() {
    let h = start().await;
    let r = call(&h, "list_fonts", json!({"query": "helvetica"})).await;
    assert!(!is_err(&r) && text(&r).contains("\"Helvetica\"") && text(&r).contains("\"weight\": 700"), "{}", text(&r));
    let r = call(&h, "measure_text", json!({"text": "Big meeting at 3.", "font": "Helvetica", "font_size": 30, "weight": "medium"})).await;
    let m: Json = serde_json::from_str(&text(&r)).unwrap();
    assert!(m["width"].as_f64().unwrap() > 150.0 && m["lines"] == json!(1) && m.get("warning").is_none(), "{m}");
    let r = call(&h, "measure_text", json!({"text": "x", "font_size": 30, "weight": "heavy"})).await;
    assert!(is_err(&r) && text(&r).contains("extra_bold"), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "text", "id": "t", "params": {"font": "Nope Sans"}})).await;
    assert!(!is_err(&r) && text(&r).contains("\"warnings\"") && text(&r).contains("Nope Sans"), "{}", text(&r));
    let r = call(&h, "set_params", json!({"node": "t", "params": {"font_size": 40}})).await;
    assert!(!is_err(&r) && !text(&r).contains("warnings"), "only edits that introduce the problem warn: {}", text(&r));
    let r = call(&h, "set_params", json!({"node": "t", "params": {"font": "Helvetica", "weight": "bold"}})).await;
    assert!(!is_err(&r) && !text(&r).contains("warnings"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn import_file_writes_and_copies_into_the_project_only() {
    let h = start().await;
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="red"/></svg>"#;
    let r = call(&h, "import_file", json!({"content": svg, "dest": "assets/box.svg"})).await;
    assert!(!is_err(&r) && text(&r).contains("\"path\": \"assets/box.svg\""), "{}", text(&r));
    assert_eq!(std::fs::read_to_string(dir.join("assets/box.svg")).unwrap(), svg);
    // Used by a node in the same breath.
    let r = call(&h, "add_node", json!({"kind": "svg", "id": "box", "params": {"file": "assets/box.svg"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"node": "box", "frame": 0})).await;
    assert!(!is_err(&r), "{}", text(&r));
    // Copy within the project; refuse to clobber; refuse to leave the project.
    let r = call(&h, "import_file", json!({"path": "assets/box.svg", "dest": "assets/copy.svg"})).await;
    assert!(!is_err(&r) && dir.join("assets/copy.svg").exists(), "{}", text(&r));
    let r = call(&h, "import_file", json!({"content": svg, "dest": "assets/box.svg"})).await;
    assert!(is_err(&r) && text(&r).contains("overwrite"), "{}", text(&r));
    let r = call(&h, "import_file", json!({"content": svg, "dest": "../escape.svg"})).await;
    assert!(is_err(&r) && text(&r).contains("inside the project folder"), "{}", text(&r));
    let r = call(&h, "import_file", json!({"content": "x", "dest": "assets/run.sh"})).await;
    assert!(is_err(&r) && text(&r).contains("copy binary files with path"), "{}", text(&r));
    let outside = tempfile::NamedTempFile::new().unwrap();
    let r = call(&h, "import_file", json!({"path": outside.path().to_str().unwrap()})).await;
    assert!(is_err(&r) && text(&r).contains("not allowed"), "{}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn add_layer_builds_an_animated_element_in_one_call() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "stack", "id": "shot"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let before = h.session.lock().history().len();
    let r = call(&h, "add_layer", json!({
        "stack": "shot", "start": 2, "end": 9, "fade_in": 0.1, "pop": true, "slide": [0, 40],
        "source": {"kind": "text", "id": "title", "params": {"text": "Hi", "position": [10, 5]}}
    })).await;
    assert!(!is_err(&r), "{}", text(&r));
    let out: Json = serde_json::from_str(&text(&r)).unwrap();
    {
        let s = h.session.lock();
        let p = s.project();
        assert_eq!(s.history().len(), before + 1, "one undo step");
        let strip = &p.nodes[out["strip"].as_str().unwrap()];
        assert_eq!(strip.time, Some(kompy_core::TimeRange { start: 2, end: 9, offset: 2 }), "media plays from its first frame at start");
        assert_eq!(strip.inputs["source"].node, out["transform"].as_str().unwrap());
        let xf = &p.nodes[out["transform"].as_str().unwrap()];
        assert_eq!(xf.inputs["source"].node, "title");
        assert!(xf.params["scale_xy"].expression().is_some_and(|e| e.starts_with("popIn(")));
        assert_eq!(xf.params["anchor"].value_at(0.0), kompy_core::Value::Vec2([10.0, 5.0]), "pops around the element");
        assert_eq!(p.nodes["shot"].inputs["layers.0"].node, strip.id);
    }
    // A second layer in front renumbers the first behind it.
    let r = call(&h, "add_layer", json!({"stack": "shot", "front": true, "source": {"kind": "solid", "id": "bg"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let out2: Json = serde_json::from_str(&text(&r)).unwrap();
    let p = h.session.lock().project().clone();
    assert_eq!(p.nodes["shot"].inputs["layers.0"].node, out2["strip"].as_str().unwrap());
    assert_eq!(p.nodes["shot"].inputs["layers.1"].node, out["strip"].as_str().unwrap());
    assert!(out2["transform"].is_null(), "no entrance, no transform");
    let r = call(&h, "render_frame", json!({"node": "shot", "frame": 5})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_layer", json!({"stack": "title", "source": {"kind": "solid"}})).await;
    assert!(is_err(&r) && text(&r).contains("not a stack"), "{}", text(&r));
}

/// A blocky noise texture moving by a known keyframed translate, with a
/// tracker on it. Truth at frame f: [30, -3] + [2, -0.8] * (f - 10).
async fn tracking_scene(h: &Harness) {
    let settings = kompy_core::Settings { width: 320, height: 180, duration: 21, ..Default::default() };
    h.session.lock().apply(kompy_core::Command::SetSettings { settings }, Actor::User).unwrap();
    let r = call(h, "apply_batch", json!({"commands": [
        {"op": "add_node", "kind": "solid", "id": "bg"},
        {"op": "add_node", "kind": "noise", "id": "tex", "inputs": {"source": "bg"}},
        {"op": "set_param", "node": "tex", "param": "amount", "value": 0.6},
        {"op": "set_param", "node": "tex", "param": "grain", "value": 3},
        {"op": "set_param", "node": "tex", "param": "animated", "value": false},
        {"op": "add_node", "kind": "transform", "id": "move", "inputs": {"source": "tex"}},
        {"op": "set_keyframe", "node": "move", "param": "translate", "frame": 0, "value": [-20, 8]},
        {"op": "set_keyframe", "node": "move", "param": "translate", "frame": 20, "value": [20, -8]},
        {"op": "add_node", "kind": "tracker", "id": "trk", "name": "T", "inputs": {"source": "move"}},
        {"op": "set_param", "node": "trk", "param": "track_1", "value": [30, -3]}
    ]})).await;
    assert!(!is_err(&r), "{}", text(&r));
}

fn track_at(h: &Harness, frame: f64) -> [f64; 2] {
    let s = h.session.lock();
    s.project().nodes["trk"].param_at("track_1", frame).unwrap().as_vec2().unwrap()
}

#[tokio::test]
async fn track_points_follows_motion_both_ways_in_one_undo_step_each() {
    let h = start().await;
    tracking_scene(&h).await;
    let truth = |f: f64| [30.0 + 2.0 * (f - 10.0), -3.0 - 0.8 * (f - 10.0)];

    let r = call(&h, "track_points", json!({"node": "T", "from": 10, "to": 20})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(v["state"], "done", "{v}");
    assert_eq!(v["tracks"][0]["frames"], 11, "{v}");
    assert_eq!(v["tracks"][0]["lost_at"], Json::Null, "{v}");
    assert!(v["tracks"][0]["min_confidence"].as_f64().unwrap() > 0.9, "{v}");

    // Backward from the same frame extends the same track.
    let r = call(&h, "track_points", json!({"node": "T", "from": 10, "to": 0})).await;
    assert!(!is_err(&r), "{}", text(&r));
    for f in [0.0, 5.0, 13.0, 20.0] {
        let (got, want) = (track_at(&h, f), truth(f));
        let err = ((got[0] - want[0]).powi(2) + (got[1] - want[1]).powi(2)).sqrt();
        assert!(err < 0.35, "frame {f}: tracked {got:?}, truth {want:?} ({err:.2} px off)");
    }
    {
        let s = h.session.lock();
        let n = &s.project().nodes["trk"];
        assert_eq!(n.params["track_1"].keys().len(), 21, "a key on every frame");
        assert!(n.param_at("confidence_1", 15.0).unwrap().as_f64().unwrap() > 0.9);
    }

    // Each job is one undo step: undoing the backward one keeps the forward one.
    let r = call(&h, "undo", json!({})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(h.session.lock().project().nodes["trk"].params["track_1"].keys().len(), 11);
}

#[tokio::test]
async fn layers_follow_a_track() {
    let h = start().await;
    tracking_scene(&h).await;
    let r = call(&h, "track_points", json!({"node": "T", "from": 10, "to": 20})).await;
    assert!(!is_err(&r), "{}", text(&r));
    // A small white dot pinned to the track, over black.
    let r = call(&h, "apply_batch", json!({"commands": [
        {"op": "add_node", "kind": "shape", "id": "dot"},
        {"op": "set_param", "node": "dot", "param": "shape", "value": "ellipse"},
        {"op": "set_param", "node": "dot", "param": "dimensions", "value": [6, 6]},
        {"op": "add_node", "kind": "transform", "id": "pin", "inputs": {"source": "dot"}},
        {"op": "set_param", "node": "pin", "param": "follow", "value": "T:track_1"}
    ]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let img = image_of(&call(&h, "render_frame", json!({"node": "pin", "frame": 20})).await);
    // Track at frame 20 is about [50, -11] from the centre: pixel (210, 79).
    assert!(img.get_pixel(210, 79)[3] > 200, "the dot sits on the track");
    assert!(img.get_pixel(160, 90)[3] < 10, "and not at the centre");

    let r = call(&h, "set_params", json!({"node": "pin", "params": {"follow": "T:track_9"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "render_frame", json!({"node": "pin", "frame": 20})).await;
    assert!(is_err(&r) && text(&r).contains("track_1 .. track_4"), "{}", text(&r));
}

#[tokio::test]
async fn track_points_explains_bad_requests() {
    let h = start().await;
    tracking_scene(&h).await;
    let r = call(&h, "track_points", json!({"node": "move"})).await;
    assert!(is_err(&r) && text(&r).contains("needs a tracker node"), "{}", text(&r));
    let r = call(&h, "track_points", json!({"node": "T", "tracks": [3]})).await;
    assert!(is_err(&r) && text(&r).contains("raise its \"tracks\" param"), "{}", text(&r));
    let r = call(&h, "track_points", json!({"node": "T", "to": 99})).await;
    assert!(is_err(&r) && text(&r).contains("outside the project"), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "tracker", "id": "lonely"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "track_points", json!({"node": "lonely"})).await;
    assert!(is_err(&r) && text(&r).contains("nothing connected"), "{}", text(&r));
}

#[tokio::test]
async fn colors_are_acescg_and_take_srgb_hex() {
    let h = start().await;
    let r = call(&h, "get_project", json!({})).await;
    assert!(text(&r).contains("ACEScg"), "get_project explains the working space");
    let info = h.client.peer_info().and_then(|i| i.instructions.clone()).unwrap_or_default();
    assert!(info.contains("ACEScg") && info.contains("NOT sRGB"), "the server instructions say so up front");

    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s", "params": {"color": "#ff0000"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let c = h.session.lock().project().nodes["s"].param_at("color", 0.0).unwrap().as_vec4().unwrap();
    assert!((c[0] - 0.6131).abs() < 1e-3 && (c[1] - 0.0702).abs() < 1e-3, "stored as ACEScg: {c:?}");
    // And it renders as the sRGB red it was written as.
    let img = image_of(&call(&h, "render_frame", json!({"node": "s"})).await);
    let p = img.get_pixel(10, 10);
    assert!(p[0] >= 254 && p[1] <= 1 && p[2] <= 1, "{p:?}");

    let r = call(&h, "set_keyframes", json!({"node": "s", "param": "color", "keys": [{"frame": 0, "value": "#00ff0080"}]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_params", json!({"node": "s", "params": {"color": "orange"}})).await;
    assert!(is_err(&r) && text(&r).contains("linear ACEScg") && text(&r).contains("#rrggbb"), "{}", text(&r));
    let r = call(&h, "list_node_kinds", json!({"kind": "solid"})).await;
    assert!(text(&r).contains("sRGB hex"), "the schema offers hex: {}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn untagged_video_is_flagged_and_explicit_spaces_win() {
    let h = start().await;
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=64x36:r=30:d=1", "-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(dir.join("plate.mp4"))
        .status()
        .expect("ffmpeg must be installed");
    assert!(ok.success());
    let r = call(&h, "add_node", json!({"kind": "video", "id": "v", "params": {"file": "plate.mp4"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "get_node", json!({"node": "v"})).await;
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        v["input_color"],
        json!({"input_transfer": "rec709", "input_gamut": "rec709", "explicit": {"transfer": false, "gamut": false}, "assumed": true}),
        "{}",
        v["input_color"]
    );
    let r = call(&h, "check", json!({"node": "v"})).await;
    assert!(text(&r).contains("colorspace_assumed"), "{}", text(&r));

    // Each half on its own: the transfer set, the gamut still from the file.
    let r = call(&h, "set_params", json!({"node": "v", "params": {"input_transfer": "sony_slog3"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "get_node", json!({"node": "v"})).await;
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(v["input_color"]["input_transfer"], "sony_slog3");
    assert_eq!(v["input_color"]["input_gamut"], "rec709");
    assert_eq!(v["input_color"]["explicit"], json!({"transfer": true, "gamut": false}));
    assert_eq!(v["input_color"]["assumed"], true, "the gamut is still a guess");
    let r = call(&h, "set_params", json!({"node": "v", "params": {"input_gamut": "sony_sgamut3_cine"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "get_node", json!({"node": "v"})).await;
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    assert_eq!(
        v["input_color"],
        json!({"input_transfer": "sony_slog3", "input_gamut": "sony_sgamut3_cine", "explicit": {"transfer": true, "gamut": true}, "assumed": false})
    );
    let r = call(&h, "check", json!({"node": "v"})).await;
    assert!(!text(&r).contains("colorspace_assumed"), "both halves explicit: not a guess");
    let r = call(&h, "set_params", json!({"node": "v", "params": {"input_gamut": "pal"}})).await;
    assert!(is_err(&r) && text(&r).contains("sony_sgamut3_cine"), "invalid values list the gamuts: {}", text(&r));
}

#[tokio::test(flavor = "multi_thread")]
async fn exports_are_tagged_and_exr_round_trips_in_acescg() {
    let h = start().await;
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s", "params": {"color": [0.3, 0.6, 0.1, 1.0]}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    for (out, codec, end) in [("still.exr", "exr", 1), ("clip.mp4", "h264", 2)] {
        let r = call(&h, "export_start", json!({"node": "s", "output": out, "codec": codec, "end": end})).await;
        assert!(!is_err(&r), "{}", text(&r));
    }
    for _ in 0..200 {
        let r = call(&h, "export_status", json!({})).await;
        if !text(&r).contains("running") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // Video: Rec.709 tags.
    let probe = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=color_primaries,color_transfer,color_space", "-of", "default=nw=1"])
        .arg(dir.join("clip.mp4"))
        .output()
        .unwrap();
    let tags = String::from_utf8_lossy(&probe.stdout);
    assert!(tags.contains("color_primaries=bt709") && tags.contains("color_transfer=bt709"), "{tags}");
    // EXR: tagged ACEScg, and importing it gives the same working values.
    let still = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "exr")).expect("an EXR");
    let detected = kompy_media::still::color_of(&still).unwrap();
    assert_eq!((detected.space, detected.assumed), (kompy_core::color::ColorSpace::ACESCG, false));
    let name = still.file_name().unwrap().to_string_lossy().to_string();
    let r = call(&h, "add_node", json!({"kind": "image", "id": "back", "params": {"file": name, "fit": "none"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let project = Arc::new(h.session.lock().project().clone());
    let (render, _) = render_fn();
    let px = render(RenderJob { project, dir: Some(dir), node: "back".into(), frame: 0, scale: 1.0, encoding: FrameEncoding::LinearPremultiplied, motion_blur: false }).unwrap();
    let c = px.pixel(5, 5);
    for (got, want) in c.iter().zip([0.3, 0.6, 0.1, 1.0]) {
        assert!((*got as f64 - want).abs() < 2e-3, "round trip {c:?}");
    }
}

/// A 120-frame clip (4 s at 30 fps) whose brightness changes every frame,
/// stored losslessly, in the project folder.
fn ramp_clip(h: &Harness) {
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    let ok = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "color=c=black:s=32x18:r=30:d=4", "-vf", "geq=lum='2*N':cb=128:cr=128", "-c:v", "png"])
        .arg(dir.join("ramp.mov"))
        .status()
        .expect("ffmpeg must be installed");
    assert!(ok.success());
    let settings = kompy_core::Settings { width: 32, height: 18, duration: 200, ..Default::default() };
    h.session.lock().apply(kompy_core::Command::SetSettings { settings }, Actor::User).unwrap();
}

async fn frame(h: &Harness, node: &str, f: i64) -> image::RgbaImage {
    let r = call(h, "render_frame", json!({"node": node, "frame": f})).await;
    assert!(!is_err(&r), "{}", text(&r));
    image_of(&r)
}

#[tokio::test(flavor = "multi_thread")]
async fn add_layer_plays_media_from_its_first_frame_and_nothing_after_it_ends() {
    let h = start().await;
    ramp_clip(&h);
    // The clip on its own: project frame k is source frame k.
    let r = call(&h, "add_node", json!({"kind": "video", "id": "raw", "params": {"file": "ramp.mov"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "stack", "id": "edit"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    // The #12 repro: placed at 75, it starts at source frame 0.
    let r = call(&h, "add_layer", json!({"stack": "edit", "source": {"kind": "video", "id": "b", "params": {"file": "ramp.mov"}}, "start": 75, "end": 180})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(frame(&h, "edit", 75).await, frame(&h, "raw", 0).await, "stack 75 shows source frame 0");
    assert_eq!(frame(&h, "edit", 179).await, frame(&h, "raw", 104).await, "stack 179 shows source frame 104");
    assert_ne!(frame(&h, "edit", 75).await, frame(&h, "raw", 75).await);

    // source_in starts partway in.
    let r = call(&h, "add_layer", json!({"stack": "edit", "front": true, "source": {"kind": "video", "id": "c", "params": {"file": "ramp.mov"}}, "start": 20, "end": 60, "source_in": 30})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(frame(&h, "edit", 20).await, frame(&h, "raw", 30).await, "source_in 30 at the window start");

    // Past the clip's end there is nothing, not a held frame.
    let empty = frame(&h, "raw", 150).await;
    assert!(empty.pixels().all(|p| p[3] == 0), "transparent after the last frame");
    assert!(frame(&h, "raw", 119).await.pixels().all(|p| p[3] == 255), "the last frame still shows");
}

#[tokio::test(flavor = "multi_thread")]
async fn check_names_media_that_runs_out_inside_its_strip() {
    let h = start().await;
    ramp_clip(&h);
    let r = call(&h, "add_node", json!({"kind": "stack", "id": "edit"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_layer", json!({"stack": "edit", "source": {"kind": "video", "id": "v", "params": {"file": "ramp.mov", "input_transfer": "rec709", "input_gamut": "rec709"}}, "start": 30, "end": 170})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "check", json!({"node": "edit"})).await;
    let report: Json = serde_json::from_str(&text(&r)).unwrap();
    let ended = report["issues"].as_array().unwrap().iter().find(|i| i["kind"] == "source_ended").unwrap_or_else(|| panic!("{report}"));
    assert_eq!(ended["frame"], 150, "30 + 120 frames");
    assert!(ended["message"].as_str().unwrap().contains("until 170"), "{ended}");
    assert!(
        !report["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "frozen" && i["frame"].as_i64().unwrap() >= 149),
        "the empty end is explained by source_ended, not reported as frozen: {report}"
    );

    // A window starting before the media is reported too.
    let strip = report["issues"].as_array().unwrap().iter().find(|i| i["kind"] == "source_ended").unwrap()["element"].as_str().unwrap().to_string();
    let id = strip.rsplit('(').next().unwrap().trim_end_matches(')').to_string();
    let r = call(&h, "set_time_range", json!({"node": id, "start": 10, "end": 150, "offset": 30})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "check", json!({"node": "edit"})).await;
    let report: Json = serde_json::from_str(&text(&r)).unwrap();
    let kinds: Vec<&str> = report["issues"].as_array().unwrap().iter().filter_map(|i| i["kind"].as_str()).collect();
    assert!(kinds.contains(&"source_not_started") && !kinds.contains(&"source_ended"), "{kinds:?}");
}

#[tokio::test]
async fn set_time_range_keeps_the_offset_when_trimming_and_starts_media_at_start() {
    let h = start().await;
    let r = call(&h, "add_node", json!({"kind": "solid", "id": "s"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let time = |h: &Harness| h.session.lock().project().nodes["s"].time.unwrap();
    let r = call(&h, "set_time_range", json!({"node": "s", "start": 40, "end": 90})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(time(&h).offset, 40, "a new range starts its media at start");
    let r = call(&h, "set_time_range", json!({"node": "s", "start": 50, "end": 90})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!((time(&h).start, time(&h).offset), (50, 40), "trimming keeps the offset");
}

#[tokio::test]
async fn inline_keyframes_need_no_ids() {
    let h = start().await;
    let keys = json!({"keys": [{"frame": 0, "value": [-20, 0]}, {"frame": 9, "value": [20, 0], "interp": "bezier"}]});
    let r = call(&h, "apply_batch", json!({"commands": [
        {"op": "add_node", "kind": "solid", "id": "s"},
        {"op": "add_node", "kind": "transform", "id": "t", "inputs": {"source": "s"}, "params": {"translate": keys}}
    ]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "transform", "id": "u", "inputs": {"source": "s"}, "params": {"translate": keys}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "set_params", json!({"node": "u", "params": {"rotate": {"keys": [{"frame": 0, "value": 0}, {"frame": 5, "value": 90}]}}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let s = h.session.lock();
    for (node, param) in [("t", "translate"), ("u", "translate"), ("u", "rotate")] {
        let keys = s.project().nodes[node].params[param].keys();
        assert_eq!(keys.len(), 2, "{node}.{param}");
        assert!(keys.iter().all(|k| k.id.starts_with("k_")), "ids generated: {keys:?}");
    }
    assert_eq!(s.project().nodes["t"].param_at("translate", 9.0).unwrap().as_vec2(), Some([20.0, 0.0]));
}

#[tokio::test]
async fn editorial_tools_edit_strips_in_one_undo_step_each() {
    let h = start().await;
    let r = call(&h, "apply_batch", json!({"commands": [
        {"op": "set_settings", "settings": {"duration": 100}},
        {"op": "add_node", "kind": "solid", "id": "src"},
        {"op": "add_node", "kind": "stack", "id": "edit"},
        {"op": "add_node", "kind": "strip", "id": "a", "inputs": {"source": "src"}},
        {"op": "set_time_range", "node": "a", "time": {"start": 0, "end": 40, "offset": 0}},
        {"op": "connect", "from": "a", "to": "edit", "port": "layers"},
        {"op": "add_node", "kind": "strip", "id": "b", "inputs": {"source": "src"}},
        {"op": "set_time_range", "node": "b", "time": {"start": 40, "end": 80, "offset": 40}},
        {"op": "connect", "from": "b", "to": "edit", "port": "layers"}
    ]})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let time = |h: &Harness, id: &str| h.session.lock().project().nodes[id].time.unwrap();
    let steps = |h: &Harness| h.session.lock().history().len();

    for (tool, args) in [
        ("split_strip", json!({"strip": "a", "frame": 20})),
        ("slip_strip", json!({"strip": "b", "frames": 5})),
        ("roll_cut", json!({"strip": "a", "frame": 15})),
        ("set_speed", json!({"strip": "b", "speed": 0.5})),
        ("reverse_strip", json!({"strip": "b"})),
        ("freeze_frame", json!({"strip": "b", "frame": 60})),
        ("ripple_trim", json!({"strip": "b", "edge": "end", "frame": 70})),
        ("ripple_delete", json!({"strip": "a"})),
    ] {
        let before = steps(&h);
        let r = call(&h, tool, args).await;
        assert!(!is_err(&r), "{tool}: {}", text(&r));
        assert_eq!(steps(&h), before + 1, "{tool} is one undo step");
    }
    let s = h.session.lock();
    assert!(!s.project().nodes.contains_key("a"), "ripple deleted");
    drop(s);
    assert_eq!(time(&h, "b").start, 25, "b moved up by a's 15 frames");

    // Mistakes explain themselves.
    let r = call(&h, "split_strip", json!({"strip": "b", "frame": 500})).await;
    assert!(is_err(&r) && text(&r).contains("not inside"), "{}", text(&r));
    let r = call(&h, "roll_cut", json!({"strip": "src", "frame": 3})).await;
    assert!(is_err(&r) && text(&r).contains("work on strips"), "{}", text(&r));
    let r = call(&h, "ripple_trim", json!({"strip": "b", "edge": "middle", "frame": 3})).await;
    assert!(is_err(&r) && text(&r).contains("\"start\" or \"end\""), "{}", text(&r));
    let r = call(&h, "set_speed", json!({"strip": "b", "speed": 40})).await;
    assert!(is_err(&r) && text(&r).contains("-16 to 16"), "{}", text(&r));
}

/// The Resolve-style sample (fixtures/resolve_3track.otio) with its media:
/// a 120-frame lossless 24 fps clip whose brightness changes every frame,
/// and a music file.
fn otio_project(h: &Harness) -> std::path::PathBuf {
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    std::fs::create_dir_all(dir.join("media")).unwrap();
    let run = |args: &[&str], out: &str| {
        let ok = std::process::Command::new("ffmpeg").args(["-hide_banner", "-loglevel", "error", "-y"]).args(args).arg(dir.join(out)).status().expect("ffmpeg must be installed");
        assert!(ok.success());
    };
    run(&["-f", "lavfi", "-i", "color=c=black:s=32x18:r=24:d=5", "-vf", "geq=lum='2*N':cb=128:cr=128", "-c:v", "png"], "media/ramp.mov");
    run(&["-f", "lavfi", "-i", "sine=f=440:d=10"], "media/score.wav");
    std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/resolve_3track.otio"), dir.join("cut.otio")).unwrap();
    dir
}

/// A stack's strips front to back: (start, end, source frame at start, speed, fade-in s).
fn strips_of(h: &Harness, stack: &str) -> Vec<(i64, i64, i64, f64, f64)> {
    let s = h.session.lock();
    let p = s.project();
    let st = &p.nodes[stack];
    let mut layers: Vec<(usize, &kompy_core::Node)> = st.inputs.iter().filter_map(|(k, l)| Some((k.strip_prefix("layers.")?.parse().ok()?, &p.nodes[&l.node]))).collect();
    layers.sort_by_key(|(i, _)| *i);
    layers
        .into_iter()
        .map(|(_, n)| {
            let t = n.time.unwrap();
            (t.start, t.end, n.strip_source_frame(t.start), n.strip_speed(t.start), n.param_at("fade_in", 0.0).and_then(|v| v.as_f64()).unwrap_or(0.0))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_a_resolve_cut_and_round_trips_it_through_otio() {
    let h = start().await;
    otio_project(&h);
    let before = h.session.lock().history().len();
    let r = call(&h, "import_timeline", json!({"file": "cut.otio"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    assert_eq!(h.session.lock().history().len(), before + 1, "one undo step");
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    let stack = v["stack"].as_str().unwrap().to_string();
    let report = v["not_imported"].to_string();
    assert!(report.contains("Glow"), "the unsupported effect is listed: {report}");

    {
        let s = h.session.lock();
        let p = s.project();
        assert_eq!(p.settings.frame_rate, kompy_core::Rational::new(24, 1), "an empty project takes the timeline's rate");
        assert_eq!(p.nodes.values().filter(|n| n.kind == "video").count(), 1, "one media node for the shared file");
        assert_eq!(p.markers["Beat_1"].frame, 24);
        assert_eq!(p.markers["Logo"].frame, 58, "a clip marker lands on the timeline");
        let a = &p.audio[0];
        assert_eq!((a.start, a.source_in, a.source_out, a.role.name()), (0, 1.0, Some(8.0), "music"));
    }
    // Front to back: V2's clip, then V1's C, B (dissolving in), A.
    assert_eq!(
        strips_of(&h, &stack),
        vec![(64, 84, 5, 1.0, 0.0), (132, 168, 0, 0.5, 0.0), (36, 108, 18, 1.0, 1.0), (0, 60, 10, 1.0, 0.0)]
    );

    // It plays the same cut: the source frame on screen at the cut points.
    let r = call(&h, "add_node", json!({"kind": "video", "id": "raw", "params": {"file": "media/ramp.mov"}})).await;
    assert!(!is_err(&r), "{}", text(&r));
    for (at, src) in [(20, 30), (61, 43), (70, 11), (90, 72), (140, 4), (150, 9)] {
        assert_eq!(frame(&h, &stack, at).await, frame(&h, "raw", src).await, "timeline frame {at} shows source frame {src}");
    }
    assert!(frame(&h, &stack, 120).await.pixels().all(|p| p[3] == 0), "the gap is empty");

    // Round trip: export, import again, same clips, in/out points and markers.
    let r = call(&h, "export_timeline", json!({"stack": stack, "output": "out/round.otio"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "import_timeline", json!({"file": "out/round.otio"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let v: Json = serde_json::from_str(&text(&r)).unwrap();
    let again = v["stack"].as_str().unwrap().to_string();
    assert_eq!(strips_of(&h, &again), strips_of(&h, &stack), "clip order, windows, in points, speed and dissolves survive");
    let s = h.session.lock();
    let p = s.project();
    assert_eq!(p.markers.get("Beat_1_2").map(|m| m.frame), Some(24));
    assert_eq!(p.markers.get("Logo_2").map(|m| m.frame), Some(58));
    assert_eq!(p.audio.len(), 2, "the re-import brings the audio clip back");
    assert_eq!((p.audio[1].start, p.audio[1].source_in, p.audio[1].source_out), (0, 1.0, Some(8.0)), "with the same placement and trim");
}

#[tokio::test]
async fn timeline_tools_explain_bad_input() {
    let h = start().await;
    let dir = h.session.lock().dir().unwrap().to_path_buf();
    std::fs::write(dir.join("not.otio"), r#"{"hello": 1}"#).unwrap();
    let r = call(&h, "import_timeline", json!({"file": "not.otio"})).await;
    assert!(is_err(&r) && text(&r).contains("not an OTIO document"), "{}", text(&r));
    let r = call(&h, "import_timeline", json!({"file": "/etc/hosts"})).await;
    assert!(is_err(&r), "outside the project is refused: {}", text(&r));
    let r = call(&h, "export_timeline", json!({"stack": "nope", "output": "x.otio"})).await;
    assert!(is_err(&r) && text(&r).contains("not a stack"), "{}", text(&r));
    let r = call(&h, "add_node", json!({"kind": "stack", "id": "st"})).await;
    assert!(!is_err(&r), "{}", text(&r));
    let r = call(&h, "export_timeline", json!({"stack": "st", "output": "x.txt"})).await;
    assert!(is_err(&r) && text(&r).contains(".otio"), "{}", text(&r));
}
