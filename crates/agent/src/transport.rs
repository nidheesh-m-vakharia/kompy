//! Local transports only: a Unix domain socket per open project in a
//! per-user `0700` directory, and a stdio bridge to it. No TCP.
//!
//! Layout (`$TMPDIR/kompy-$UID/`):
//!   `<id>.sock`  the app's MCP socket for one project
//!   `<id>.json`  registry entry: project folder, socket path, app pid
//! `<id>` is a hash of the project folder (or `untitled-<pid>`).

use std::hash::{Hash, Hasher};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use kompy_core::SharedSession;
use rmcp::ServiceExt;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{UnixListener, UnixStream};

use crate::export::ExportManager;
use crate::{KompyServer, RenderFn};

/// The per-user socket directory, created with mode 0700.
pub fn registry_dir() -> Result<PathBuf> {
    let base = std::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let dir = base.join(format!("kompy-{uid}"));
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn project_key(project_dir: Option<&Path>) -> String {
    match project_dir {
        Some(d) => {
            let norm = kompy_core::policy::normalize(d);
            let mut h = std::collections::hash_map::DefaultHasher::new();
            norm.hash(&mut h);
            format!("{:016x}", h.finish())
        }
        None => format!("untitled-{}", std::process::id()),
    }
}

/// Socket path for a project (whether or not an app is serving it).
pub fn socket_path_for(project_dir: Option<&Path>) -> Result<PathBuf> {
    Ok(registry_dir()?.join(format!("{}.sock", project_key(project_dir))))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub project_dir: Option<PathBuf>,
    pub socket: PathBuf,
    pub pid: u32,
}

fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// Live registry entries (stale ones are removed).
pub fn running() -> Result<Vec<RegistryEntry>> {
    let dir = registry_dir()?;
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir)? {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(entry) = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str::<RegistryEntry>(&t).ok()) else {
            continue;
        };
        if pid_alive(entry.pid) && entry.socket.exists() {
            out.push(entry);
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    Ok(out)
}

/// Picks the socket of the running app for `project`, or the only running
/// app when no project is given.
pub fn find_socket(project: Option<&Path>) -> Result<PathBuf> {
    let live = running()?;
    if let Some(p) = project {
        let want = socket_path_for(Some(p))?;
        if live.iter().any(|e| e.socket == want) {
            return Ok(want);
        }
        bail!(
            "no running Kompy app has {} open. Open it in Kompy, or run `kompy mcp --headless {}` to edit it without the app.",
            p.display(),
            p.display()
        );
    }
    match live.as_slice() {
        [one] => Ok(one.socket.clone()),
        [] => bail!("no running Kompy app found. Start Kompy, or run `kompy mcp --headless <project-dir>`."),
        many => bail!(
            "several Kompy windows are running; pass --project <dir>. Open projects: {}",
            many.iter()
                .map(|e| e.project_dir.as_ref().map_or("(untitled)".to_string(), |d| d.display().to_string()))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Runs one MCP session over a byte stream until the client disconnects.
pub async fn serve<IO>(session: SharedSession, render: RenderFn, io: IO) -> Result<()>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    serve_with(KompyServer::new(session, render), io).await
}

async fn serve_with<IO>(server: KompyServer, io: IO) -> Result<()>
where
    IO: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let running = server.serve(io).await.context("MCP handshake failed")?;
    running.waiting().await?;
    Ok(())
}

/// Accepts MCP connections on `socket` forever; each gets its own session
/// over the shared project. Removes a stale socket file first.
/// Exports started by agents go to `exports`, so a host can show them.
pub async fn listen(session: SharedSession, render: RenderFn, exports: Arc<ExportManager>, socket: &Path) -> Result<()> {
    if socket.exists() {
        std::fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket).with_context(|| format!("binding {}", socket.display()))?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    loop {
        let (stream, _) = listener.accept().await?;
        let server = KompyServer::with_exports(session.clone(), render.clone(), exports.clone());
        tokio::spawn(async move {
            if let Err(e) = serve_with(server, stream).await {
                log::warn!("agent connection ended: {e:#}");
            }
        });
    }
}

/// A listener running on its own thread. Dropping it removes the socket
/// and registry entry (the thread exits with the process).
pub struct AgentHandle {
    pub socket: PathBuf,
    registry_file: PathBuf,
}

impl Drop for AgentHandle {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.registry_file);
    }
}

/// For hosts without a tokio runtime (the GPUI app): starts a listener for
/// the project on a background thread and registers it for `kompy mcp`.
pub fn spawn_listener(
    session: SharedSession,
    render: RenderFn,
    exports: Arc<ExportManager>,
    project_dir: Option<&Path>,
) -> Result<AgentHandle> {
    let socket = socket_path_for(project_dir)?;
    let registry_file = socket.with_extension("json");
    let entry = RegistryEntry {
        project_dir: project_dir.map(kompy_core::policy::normalize),
        socket: socket.clone(),
        pid: std::process::id(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    // Bind synchronously so errors surface here, then serve on the thread.
    let sock = socket.clone();
    std::thread::Builder::new().name("kompy-agent".into()).spawn(move || {
        runtime.block_on(async move {
            if let Err(e) = listen(session, render, exports, &sock).await {
                log::error!("agent listener stopped: {e:#}");
            }
        })
    })?;
    // Wait briefly for the socket to appear.
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    kompy_core::file::write_atomic(&registry_file, serde_json::to_string_pretty(&entry)?.as_bytes())
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    Ok(AgentHandle { socket, registry_file })
}

/// `kompy mcp`: pipes this process's stdin/stdout to the app's socket.
pub async fn bridge_stdio(socket: &Path) -> Result<()> {
    let stream = UnixStream::connect(socket).await.with_context(|| format!("connecting to {}", socket.display()))?;
    let (mut rd, mut wr) = stream.into_split();
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let up = async move {
        let r = tokio::io::copy(&mut stdin, &mut wr).await;
        let _ = tokio::io::AsyncWriteExt::shutdown(&mut wr).await;
        r
    };
    let down = async move {
        let r = tokio::io::copy(&mut rd, &mut stdout).await;
        let _ = tokio::io::AsyncWriteExt::flush(&mut stdout).await;
        r
    };
    // Stdin closing half-closes the socket; the session ends when the app
    // closes its side.
    tokio::spawn(up);
    down.await?;
    Ok(())
}
