//! Socket transport and export-node export, end to end.

use std::sync::Arc;

use kompy_agent::{KompyServer, RenderFn, RenderJob};
use kompy_core::{Actor, Session};
use kompy_media::encode::FrameEncoding;
use kompy_render::{Encoding, Gpu, Readback, RenderRequest, Renderer};
use rmcp::model::{CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock, Implementation};
use rmcp::{ClientHandler, ServiceExt};
use serde_json::{Value as Json, json};

#[derive(Clone)]
struct TestClient;

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(ClientCapabilities::default(), Implementation::new("socket-agent", "1.0"))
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

fn args(v: Json) -> serde_json::Map<String, Json> {
    v.as_object().cloned().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn unix_socket_listener_serves_and_registers() {
    let (render, catalog) = render_fn();
    let proj = tempfile::tempdir().unwrap();
    let session = Session::with_project(catalog, Default::default(), Some(proj.path().to_path_buf())).into_shared();
    let handle = kompy_agent::spawn_listener(session.clone(), render, Default::default(), Some(proj.path())).unwrap();
    let meta = std::fs::metadata(handle.socket.parent().unwrap()).unwrap();
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777, 0o700, "socket dir is private");
    assert_eq!(kompy_agent::find_socket(Some(proj.path())).unwrap(), handle.socket);

    let stream = tokio::net::UnixStream::connect(&handle.socket).await.unwrap();
    let client = TestClient.serve(stream).await.unwrap();
    let r = client.call_tool(CallToolRequestParams::new("add_node").with_arguments(args(json!({"kind": "solid", "name": "Sock"})))).await.unwrap();
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    assert!(session.lock().project().find("Sock").is_some(), "edit reached the shared session");
    assert_eq!(session.lock().history()[0].actor, Actor::Agent("socket-agent".into()));
    client.cancel().await.unwrap();

    let sock = handle.socket.clone();
    drop(handle);
    assert!(!sock.exists(), "socket removed on drop");
    assert!(kompy_agent::find_socket(Some(proj.path())).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn export_node_settings_drive_an_export() {
    let (render, catalog) = render_fn();
    let proj = tempfile::tempdir().unwrap();
    let mut s = Session::with_project(catalog, Default::default(), Some(proj.path().to_path_buf()));
    s.apply(
        kompy_core::Command::SetSettings { settings: kompy_core::Settings { width: 64, height: 36, duration: 10, ..Default::default() } },
        Actor::User,
    )
    .unwrap();
    let session = s.into_shared();
    let (server_io, client_io) = tokio::io::duplex(1 << 16);
    let server = KompyServer::new(session.clone(), render);
    tokio::spawn(async move { server.serve(server_io).await.unwrap().waiting().await.unwrap() });
    let client = TestClient.serve(client_io).await.unwrap();
    let call = |tool: &'static str, v: Json| {
        let client = &client;
        async move { client.call_tool(CallToolRequestParams::new(tool).with_arguments(args(v))).await.unwrap() }
    };

    let r = call(
        "apply_batch",
        json!({"commands": [
            {"op": "add_node", "kind": "solid", "id": "s"},
            {"op": "add_node", "kind": "export", "id": "out", "inputs": {"source": "s"},
             "params": {"output": "renders/clip.mp4", "codec": "h264", "end": 4}}
        ]}),
    )
    .await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let r = call("export_start", json!({"export_node": "out"})).await;
    assert!(r.is_error == Some(true) && text(&r).contains("does not exist"), "{}", text(&r));
    std::fs::create_dir_all(proj.path().join("renders")).unwrap();
    let r = call("export_start", json!({"export_node": "out"})).await;
    assert_ne!(r.is_error, Some(true), "{}", text(&r));
    let id = serde_json::from_str::<Json>(&text(&r)).unwrap()["job_id"].as_u64().unwrap();
    let mut last = Json::Null;
    for _ in 0..400 {
        last = serde_json::from_str(&text(&call("export_status", json!({"job_id": id})).await)).unwrap();
        if last["state"] != json!("running") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(last["state"], json!("done"), "{last}");
    assert_eq!(last["frames_done"], json!(4));
    assert!(proj.path().join("renders/clip.mp4").exists());
}
