//! Child process management with graceful shutdown.
//!
//! Handles: port checking, spawn, PID tracking, stderr capture,
//! SIGTERM → timeout → SIGKILL, process group cleanup.

use std::time::Duration;

use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tracing::{debug, info, warn};

use crate::error::{PuenteError, Result};

/// Ring buffer for capturing last N lines of stderr. Uses VecDeque for O(1) push/pop.
#[derive(Debug)]
pub struct StderrRing {
    lines: std::collections::VecDeque<String>,
    capacity: usize,
}

impl StderrRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            lines: std::collections::VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, line: String) {
        if self.lines.len() >= self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub fn dump(&self) -> String {
        self.lines.iter().cloned().collect::<Vec<_>>().join("\n")
    }
}

/// Managed child process with stderr capture and graceful shutdown.
pub struct ManagedProcess {
    pub name: String,
    pub pid: u32,
    child: Child,
    stderr_ring: std::sync::Arc<tokio::sync::Mutex<StderrRing>>,
    _stderr_task: tokio::task::JoinHandle<()>,
}

impl ManagedProcess {
    /// Spawn a new process. Captures stderr into a ring buffer.
    /// Arguments are passed as a fixed list — no shell expansion.
    pub async fn spawn(
        name: &str,
        program: &str,
        args: &[&str],
        env: &[(&str, &str)],
    ) -> Result<Self> {
        info!(name, program, ?args, "spawning process");

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        for (k, v) in env {
            cmd.env(k, v);
        }

        let mut child = cmd.spawn().map_err(PuenteError::Io)?;
        let pid = child.id().unwrap_or(0);
        info!(name, pid, "process spawned");

        let stderr = child.stderr.take().expect("stderr piped");
        let ring = std::sync::Arc::new(tokio::sync::Mutex::new(StderrRing::new(50)));
        let ring_clone = ring.clone();
        let name_clone = name.to_string();

        let stderr_task = tokio::spawn(async move {
            let reader = BufReader::new(stderr);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                debug!(process = %name_clone, "{}", line);
                ring_clone.lock().await.push(line);
            }
        });

        Ok(Self {
            name: name.to_string(),
            pid,
            child,
            stderr_ring: ring,
            _stderr_task: stderr_task,
        })
    }

    pub async fn stderr_dump(&self) -> String {
        self.stderr_ring.lock().await.dump()
    }

    /// Graceful shutdown: SIGTERM → wait 2s → SIGKILL.
    pub async fn shutdown(&mut self) -> Result<()> {
        info!(name = %self.name, pid = self.pid, "shutting down");

        if self.pid == 0 {
            warn!(name = %self.name, "pid is 0, skipping signal, using kill()");
            self.child.kill().await.ok();
            return Ok(());
        }

        #[cfg(unix)]
        {
            use std::process::Command;
            Command::new("kill")
                .args(["-TERM", &self.pid.to_string()])
                .output()
                .ok();
        }

        match tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await {
            Ok(Ok(status)) => {
                info!(name = %self.name, ?status, "process exited after SIGTERM");
            }
            _ => {
                warn!(name = %self.name, pid = self.pid, "SIGTERM timeout, sending SIGKILL");
                self.child.kill().await.ok();
            }
        }
        Ok(())
    }

    pub fn is_running(&mut self) -> bool {
        self.child.try_wait().ok().flatten().is_none()
    }
}

/// Check if a port is available by attempting to bind.
pub fn check_port_available(port: u16) -> Result<()> {
    use std::net::TcpListener;
    match TcpListener::bind(("127.0.0.1", port)) {
        Ok(_) => Ok(()),
        Err(_) => Err(PuenteError::PortInUse { port }),
    }
}

/// Wait for a TCP port to become responsive.
pub async fn wait_for_port(port: u16, timeout_secs: u64) -> Result<()> {
    use tokio::net::TcpStream;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if tokio::time::Instant::now() > deadline {
            return Err(PuenteError::PortInUse { port });
        }
        match TcpStream::connect(("127.0.0.1", port)).await {
            Ok(_) => return Ok(()),
            Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
}
