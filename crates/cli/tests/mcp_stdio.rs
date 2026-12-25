//! The real binary as an agent launches it: `kompy mcp --headless DIR` over
//! stdio JSON-RPC. Initialize, list tools, edit, render a frame, save.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

#[test]
fn headless_mcp_over_stdio() {
    if kompy_render::Gpu::headless().is_err() {
        eprintln!("SKIP: no GPU adapter");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("p.kompy");
    let mut child = Command::new(env!("CARGO_BIN_EXE_kompy"))
        .args(["mcp", "--headless"])
        .arg(&project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut id = 0;
    let mut send = |method: &str, params: Value, notify: bool| -> Option<Value> {
        let mut msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if !notify {
            id += 1;
            msg["id"] = json!(id);
        }
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        if notify {
            return None;
        }
        loop {
            let mut line = String::new();
            assert!(out.read_line(&mut line).unwrap() > 0, "server closed stdout");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) {
                return Some(v);
            }
        }
    };
    let init = send(
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "stdio-agent", "version": "1"}}),
        false,
    )
    .unwrap();
    assert!(init["result"]["serverInfo"]["name"].is_string(), "{init}");
    send("notifications/initialized", json!({}), true);
    let tools = send("tools/list", json!({}), false).unwrap();
    assert!(tools["result"]["tools"].as_array().unwrap().len() >= 20, "{tools}");
    let add = send("tools/call", json!({"name": "add_node", "arguments": {"kind": "solid", "id": "bg"}}), false).unwrap();
    assert_ne!(add["result"]["isError"], json!(true), "{add}");
    let frame = send("tools/call", json!({"name": "render_frame", "arguments": {"node": "bg", "scale": 0.1}}), false).unwrap();
    let content = frame["result"]["content"].as_array().unwrap();
    assert!(content.iter().any(|c| c["type"] == "image" && c["mimeType"] == "image/png"), "{frame}");
    let saved = send("tools/call", json!({"name": "save_project", "arguments": {}}), false).unwrap();
    assert_ne!(saved["result"]["isError"], json!(true), "{saved}");
    drop(send);
    drop(stdin);
    let _ = child.kill();
    assert!(project.join("project.json").exists());
}
