//! Unix socket JSON-RPC 2.0 client for the `seemux` CLI.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

/// Resolve the target Unix socket path using priority:
/// 1. Explicit `--socket <path>` flag
/// 2. `$SEEMUX_SOCKET` environment variable (when non-empty)
/// 3. Explicit `--instance <name>` flag
/// 4. Default `runtime::runtime_dir().join("seemux.sock")` (respects `$SEEMUX_INSTANCE`)
pub fn resolve_socket_path(
    socket_override: Option<&Path>,
    instance_override: Option<&str>,
) -> PathBuf {
    let env_socket = std::env::var_os("SEEMUX_SOCKET").map(PathBuf::from);
    resolve_socket_path_with_env(socket_override, env_socket.as_deref(), instance_override)
}

fn resolve_socket_path_with_env(
    socket_override: Option<&Path>,
    env_socket: Option<&Path>,
    instance_override: Option<&str>,
) -> PathBuf {
    if let Some(path) = socket_override.filter(|p| !p.as_os_str().is_empty()) {
        return path.to_path_buf();
    }

    if let Some(path) = env_socket.filter(|p| !p.as_os_str().is_empty()) {
        return path.to_path_buf();
    }

    if let Some(inst) = instance_override.filter(|s| !s.is_empty()) {
        return crate::runtime::runtime_dir_for(Some(inst)).join("seemux.sock");
    }

    crate::runtime::runtime_dir().join("seemux.sock")
}

/// Send a fire-and-forget JSON-RPC 2.0 notification (no `id`, no response expected).
pub fn send_notification(
    socket_path: &Path,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<(), String> {
    let mut stream = connect_stream(socket_path, timeout)?;
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    });
    let line = format!("{}\n", serde_json::to_string(&payload).map_err(|e| e.to_string())?);
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("failed to send '{method}': {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("failed to flush '{method}': {e}"))?;
    Ok(())
}

/// Send a JSON-RPC 2.0 request and wait for its response `result` (or return the RPC error message).
pub fn send_request(
    socket_path: &Path,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, String> {
    let mut stream = connect_stream(socket_path, timeout)?;

    let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let req_id = format!("cli-{}-{seq}", std::process::id());

    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "method": method,
        "params": params,
    });

    let msg = format!("{}\n", serde_json::to_string(&request).map_err(|e| e.to_string())?);
    stream
        .write_all(msg.as_bytes())
        .map_err(|e| format!("failed to send command '{method}': {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("failed to flush command '{method}': {e}"))?;

    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    let bytes = reader
        .read_line(&mut line)
        .map_err(|e| format!("failed to read response for '{method}': {e}"))?;

    if bytes == 0 {
        return Err(format!("no response from seemux for '{method}'"));
    }

    let response: serde_json::Value = serde_json::from_str(&line)
        .map_err(|e| format!("failed to parse JSON-RPC response: {e}"))?;

    if let Some(err) = response.get("error") {
        let message = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return Err(message.to_string());
    }

    Ok(response.get("result").cloned().unwrap_or(serde_json::Value::Null))
}

fn connect_stream(socket_path: &Path, timeout: Duration) -> Result<UnixStream, String> {
    let stream = UnixStream::connect(socket_path).map_err(|e| {
        format!(
            "Could not connect to seemux socket at {}: {e}\nIs seemux running?",
            socket_path.display()
        )
    })?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_socket_path_respects_priority() {
        let explicit = Path::new("/tmp/custom.sock");
        let env = Path::new("/tmp/env.sock");

        // 1. Explicit --socket wins over everything
        assert_eq!(
            resolve_socket_path_with_env(Some(explicit), Some(env), Some("work")),
            explicit,
        );

        // 2. $SEEMUX_SOCKET wins over --instance
        assert_eq!(
            resolve_socket_path_with_env(None, Some(env), Some("work")),
            env,
        );

        // 3. --instance scopes directory name
        let inst_path = resolve_socket_path_with_env(None, None, Some("work"));
        assert!(inst_path.to_string_lossy().contains("seemux-work"));
        assert!(inst_path.ends_with("seemux.sock"));
    }
}
