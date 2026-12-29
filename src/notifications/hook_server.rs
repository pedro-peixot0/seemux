use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;

use crate::config::SocketMode;
use super::hook_handler::HookEvent;

/// A command request sent over the socket (distinguished by having a `request_id`).
pub struct CommandRequest {
    pub request_id: String,
    pub command: String,
    pub params: serde_json::Value,
    pub response_tx: mpsc::SyncSender<CommandResponse>,
}

/// Response sent back to the socket client after processing a command.
#[derive(serde::Serialize)]
pub struct CommandResponse {
    pub request_id: String,
    pub status: String,
    pub data: serde_json::Value,
}

#[derive(serde::Deserialize)]
pub struct JsonRpcMessage {
    pub jsonrpc: String,
    pub id: Option<serde_json::Value>,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Messages coming in over the socket — either hook events or commands.
pub enum SocketMessage {
    Hook(HookEvent),
    Command(CommandRequest),
}

pub struct HookServer {
    socket_path: PathBuf,
    socket_mode: SocketMode,
}

impl HookServer {
    pub fn new(socket_mode: SocketMode) -> Self {
        let socket_dir = crate::runtime::runtime_dir();
        std::fs::create_dir_all(&socket_dir).expect("Failed to create socket directory");

        let socket_path = socket_dir.join("seemux.sock");

        // Clean up stale socket
        let _ = std::fs::remove_file(&socket_path);

        Self { socket_path, socket_mode }
    }

    #[cfg(test)]
    fn with_path(socket_path: PathBuf, socket_mode: SocketMode) -> Self {
        let _ = std::fs::remove_file(&socket_path);
        Self { socket_path, socket_mode }
    }

    pub fn socket_path(&self) -> &PathBuf {
        &self.socket_path
    }

    /// Start listening in a background thread. Returns a receiver for socket messages.
    pub fn start(&self) -> mpsc::Receiver<SocketMessage> {
        let (tx, rx) = mpsc::channel();
        if self.socket_mode == SocketMode::Off {
            return rx;
        }

        let path = self.socket_path.clone();
        let mode = self.socket_mode;

        let _ = thread::Builder::new().name("hook-server".into()).spawn(move || {
            let listener = match UnixListener::bind(&path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("Failed to bind socket at {}: {e}", path.display());
                    return;
                }
            };

            // Set non-blocking with a timeout so the thread can exit when the app closes
            listener.set_nonblocking(false).ok();

            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let tx = tx.clone();

                thread::spawn(move || {
                    let authorized = is_peer_authorized(&stream, mode);
                    let reader = BufReader::new(&stream);

                    for line in reader.lines() {
                        let Ok(line) = line else { break };

                        if line.trim().is_empty() {
                            continue;
                        }

                        let msg = match serde_json::from_str::<JsonRpcMessage>(&line) {
                            Ok(m) => m,
                            Err(e) => {
                                eprintln!("Failed to parse socket message as JSON-RPC 2.0: {e}");
                                continue;
                            }
                        };

                        if msg.jsonrpc != "2.0" {
                            eprintln!("Invalid jsonrpc version: {}", msg.jsonrpc);
                            continue;
                        }

                        if !authorized {
                            if let Some(id_val) = &msg.id {
                                let rpc_resp = serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": id_val,
                                    "error": {
                                        "code": -32001,
                                        "message": "unauthorized peer: socket_mode is children-only"
                                    }
                                });
                                if let Ok(json) = serde_json::to_string(&rpc_resp)
                                    && let Ok(mut writer) = stream.try_clone()
                                {
                                    let _ = writeln!(writer, "{json}");
                                    let _ = writer.flush();
                                }
                            }
                            break;
                        }

                        if let Some(id_val) = &msg.id {
                            let request_id = match id_val {
                                serde_json::Value::String(s) => s.clone(),
                                serde_json::Value::Number(n) => n.to_string(),
                                other => other.to_string(),
                            };

                            let (resp_tx, resp_rx) = mpsc::sync_channel(1);

                            let request = CommandRequest {
                                request_id,
                                command: msg.method,
                                params: msg.params,
                                response_tx: resp_tx,
                            };

                            if tx.send(SocketMessage::Command(request)).is_err() {
                                break;
                            }

                            // Block waiting for the main thread to process and respond
                            if let Ok(response) = resp_rx.recv() {
                                let rpc_resp = if response.status == "error" {
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": response.request_id,
                                        "error": {
                                            "code": -32603,
                                            "message": response.data.get("error").and_then(|e| e.as_str()).unwrap_or("Internal error")
                                        }
                                    })
                                } else {
                                    serde_json::json!({
                                        "jsonrpc": "2.0",
                                        "id": response.request_id,
                                        "result": response.data
                                    })
                                };

                                if let Ok(json) = serde_json::to_string(&rpc_resp)
                                    && let Ok(mut writer) = stream.try_clone()
                                {
                                    let _ = writeln!(writer, "{json}");
                                    let _ = writer.flush();
                                }
                            }
                        } else {
                            let session_id = msg.params.get("session_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();

                            let event = HookEvent {
                                event: msg.method,
                                session_id,
                                payload: msg.params,
                            };

                            let _ = tx.send(SocketMessage::Hook(event));
                        }
                    }
                });
            }
        });

        rx
    }
}

impl Drop for HookServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/// Pure helper: check whether `candidate_pid` equals or descends from `ancestor_pid`
/// using `parent_of(pid) -> Option<u32>`, bounded to avoid cycles.
fn is_descendant_of(
    candidate_pid: u32,
    ancestor_pid: u32,
    mut parent_of: impl FnMut(u32) -> Option<u32>,
) -> bool {
    if candidate_pid == 0 || ancestor_pid == 0 {
        return false;
    }

    let mut cur = candidate_pid;
    for _ in 0..64 {
        if cur == ancestor_pid {
            return true;
        }
        if cur <= 1 {
            return false;
        }
        let Some(ppid) = parent_of(cur) else {
            return false;
        };
        if ppid == cur {
            return false;
        }
        cur = ppid;
    }

    false
}

#[cfg(target_os = "linux")]
fn read_proc_ppid(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = stat.rsplit_once(')')?.1;
    let mut fields = rest.split_whitespace();
    let _state = fields.next()?;
    fields.next()?.parse::<u32>().ok()
}

#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;

    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let ret = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };

    if ret == 0 && cred.pid > 0 {
        Some(cred.pid as u32)
    } else {
        None
    }
}

fn is_peer_authorized(stream: &UnixStream, mode: SocketMode) -> bool {
    match mode {
        SocketMode::User => true,
        SocketMode::Off => false,
        SocketMode::ChildrenOnly => {
            #[cfg(target_os = "linux")]
            {
                let self_pid = std::process::id();
                peer_pid(stream).is_some_and(|pid| is_descendant_of(pid, self_pid, read_proc_ppid))
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = stream;
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_descendant_of_walks_ancestry_chain() {
        let parents = |pid: u32| -> Option<u32> {
            match pid {
                400 => Some(300),
                300 => Some(200),
                200 => Some(100),
                100 => Some(1),
                _ => None,
            }
        };

        assert!(is_descendant_of(100, 100, parents));
        assert!(is_descendant_of(400, 100, parents));
        assert!(!is_descendant_of(400, 999, parents));
        assert!(!is_descendant_of(0, 100, parents));
    }

    #[test]
    fn is_descendant_of_handles_cycles_safely() {
        let cycle = |pid: u32| -> Option<u32> {
            match pid {
                10 => Some(20),
                20 => Some(10),
                _ => None,
            }
        };

        assert!(!is_descendant_of(10, 999, cycle));
    }

    #[test]
    fn hook_server_roundtrips_jsonrpc_command() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("test.sock");
        let server = HookServer::with_path(sock_path.clone(), SocketMode::User);
        let rx = server.start();

        // Wait briefly for the listener thread to bind
        let mut stream = None;
        for _ in 0..40 {
            if let Ok(s) = UnixStream::connect(&sock_path) {
                stream = Some(s);
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut stream = stream.expect("connected to test hook server");

        let req = "{\"jsonrpc\":\"2.0\",\"id\":\"r1\",\"method\":\"ping\",\"params\":{\"x\":1}}\n";
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let msg = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        match msg {
            SocketMessage::Command(cmd) => {
                assert_eq!(cmd.request_id, "r1");
                assert_eq!(cmd.command, "ping");
                assert_eq!(cmd.params["x"], 1);
                cmd.response_tx
                    .send(CommandResponse {
                        request_id: cmd.request_id,
                        status: "ok".to_string(),
                        data: serde_json::json!({ "pong": true }),
                    })
                    .unwrap();
            }
            SocketMessage::Hook(_) => panic!("expected Command"),
        }

        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let resp: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], "r1");
        assert_eq!(resp["result"]["pong"], true);
    }
}
