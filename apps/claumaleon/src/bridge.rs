//! The bridge: Claude Code's own tools offered to Antigravity as the MCP server `claude`.
//!
//! A task that may use them listens on a private unix socket of its own ([`listen`]) and
//! offers `agy` an MCP server that is this very binary run as `claumaleon bridge` ([`pipe`]):
//! it only pipes lines between its stdio and that socket, after a token proving it was
//! started for this task. The task serves MCP itself ([`serve`]): `tools/list` lists the
//! tools Claude Code offered the subagent, and `tools/call` passes the call on to the
//! daemon ([`ToolCall`]), which hands it to Claude Code as a `tool_use`, and answers with
//! what Claude Code brought back. Claude Code runs the tool with its own permission rules,
//! hooks and checkpoints.

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use claumaleon_acp::{MAX_LINE, McpServer};
use claumaleon_daemon::{ToolCall, ToolOutcome};
use claumaleon_route::offload::{CLAUDE_TOOLS_SERVER, ClaudeTool, fit_input};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// The subcommand `agy` runs as the MCP server.
pub const SUBCOMMAND: &str = "bridge";

/// The environment variable naming the task's socket.
const SOCKET_ENV: &str = "CLAUMALEON_BRIDGE_SOCKET";

/// The environment variable carrying the task's token.
const TOKEN_ENV: &str = "CLAUMALEON_BRIDGE_TOKEN";

/// The MCP protocol version answered when the client names none.
const MCP_VERSION: &str = "2025-06-18";

/// JSON-RPC's "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

/// The longest socket path macOS takes (`sun_path` holds 104 bytes).
const MAX_SOCKET_PATH: usize = 103;

/// The most messages waiting to be written to the agent.
const OUTBOX: usize = 64;

/// The prefix of the names the agent gives the bridged tools (`mcp_claude_Edit`).
pub fn tool_prefix() -> String {
    format!("mcp_{CLAUDE_TOOLS_SERVER}_")
}

/// A task's socket, listening while this lives; the socket file goes with it.
pub struct Listening {
    path: PathBuf,
    accept: JoinHandle<()>,
    /// The MCP server to offer the agent.
    pub server: McpServer,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.accept.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut buf))
        .map_err(|e| format!("reading /dev/urandom: {e}"))?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Listens on a new socket in `dir` (created, private) for the MCP server the agent starts,
/// serving `tools` and passing their calls on to `calls`.
pub fn listen(
    dir: &Path,
    tools: Vec<ClaudeTool>,
    calls: mpsc::Sender<ToolCall>,
) -> Result<Listening, String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.sock", random_hex(8)?));
    let text = path
        .to_str()
        .filter(|p| p.len() <= MAX_SOCKET_PATH)
        .ok_or_else(|| format!("the bridge socket path is too long: {}", path.display()))?
        .to_owned();
    let listener =
        UnixListener::bind(&path).map_err(|e| format!("cannot listen on {text}: {e}"))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let token = random_hex(32)?;
    let command = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_owned))
        .ok_or("cannot tell where this binary is")?;
    let server = McpServer {
        name: CLAUDE_TOOLS_SERVER.to_owned(),
        command,
        args: vec![SUBCOMMAND.to_owned()],
        env: vec![
            (SOCKET_ENV.to_owned(), text),
            (TOKEN_ENV.to_owned(), token.clone()),
        ],
    };
    let tools = Arc::new(tools);
    let accept = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (tools, calls, token) = (tools.clone(), calls.clone(), token.clone());
            tokio::spawn(async move {
                let (read, write) = stream.into_split();
                let mut read = BufReader::new(read);
                match read_line(&mut read).await {
                    Ok(Some(line)) if line.trim_end() == token => {}
                    _ => return,
                }
                serve(read, write, tools, calls).await;
            });
        }
    });
    Ok(Listening {
        path,
        accept,
        server,
    })
}

/// Reads one line of at most [`MAX_LINE`] bytes; `None` at the end of the stream.
async fn read_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let n = (&mut *reader)
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if line.len() > MAX_LINE {
        return Err(std::io::Error::other("line too long"));
    }
    String::from_utf8(line)
        .map(Some)
        .map_err(|_| std::io::Error::other("not UTF-8"))
}

/// Serves MCP (JSON-RPC 2.0, one message per line) over `reader` and `writer` until the
/// stream ends.
pub async fn serve<R, W>(
    reader: BufReader<R>,
    mut writer: W,
    tools: Arc<Vec<ClaudeTool>>,
    calls: mpsc::Sender<ToolCall>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out, mut outbox) = mpsc::channel::<Value>(OUTBOX);
    let writing = tokio::spawn(async move {
        while let Some(message) = outbox.recv().await {
            let Ok(mut line) = serde_json::to_vec(&message) else {
                continue;
            };
            line.push(b'\n');
            if writer.write_all(&line).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let mut reader = reader;
    while let Ok(Some(line)) = read_line(&mut reader).await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Notifications (no id) and responses (no method) need no answer.
        let (Some(id), Some(method)) = (
            message.get("id").cloned(),
            message.get("method").and_then(Value::as_str),
        ) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
        let answer = match method {
            "initialize" => reply(json!({
                "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or(MCP_VERSION),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": CLAUDE_TOOLS_SERVER, "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => reply(json!({})),
            "tools/list" => reply(json!({"tools": tools.iter().map(|t| json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": t.input_schema,
            })).collect::<Vec<_>>()})),
            "tools/call" => {
                let (tools, calls, out) = (tools.clone(), calls.clone(), out.clone());
                tokio::spawn(async move {
                    let result = call(&tools, &calls, &params).await;
                    let _ = out
                        .send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
                        .await;
                });
                continue;
            }
            _ => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": METHOD_NOT_FOUND, "message": "not offered by this server"}})
            }
        };
        if out.send(answer).await.is_err() {
            break;
        }
    }
    drop(out);
    // Answers still on their way go out unless the agent is gone.
    let _ = writing.await;
}

fn failed(why: &str) -> Value {
    json!({"content": [{"type": "text", "text": why}], "isError": true})
}

/// One `tools/call`: passed on to the daemon and answered with what Claude Code brought.
async fn call(tools: &[ClaudeTool], calls: &mpsc::Sender<ToolCall>, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let Some(tool) = tools.iter().find(|t| t.name == name) else {
        return failed(&format!("No tool named {name:?}."));
    };
    let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
    let (reply, outcome) = oneshot::channel();
    let call = ToolCall {
        name: tool.name.clone(),
        input: fit_input(&tool.input_schema, arguments),
        reply,
    };
    if calls.send(call).await.is_err() {
        return failed("The task is over; the call was not made.");
    }
    match outcome.await {
        Ok(ToolOutcome { content, is_error }) => json!({"content": content, "isError": is_error}),
        Err(_) => failed("Claude Code brought no result for this call."),
    }
}

/// `claumaleon bridge`: pipes stdio to the task's socket (the agent runs it as the MCP
/// server).
pub async fn pipe() -> anyhow::Result<()> {
    let path = std::env::var_os(SOCKET_ENV).context("only Antigravity starts the bridge")?;
    let token = std::env::var(TOKEN_ENV).context("only Antigravity starts the bridge")?;
    let stream = UnixStream::connect(&path)
        .await
        .context("the task is over")?;
    let (mut read, mut write) = stream.into_split();
    write.write_all(format!("{token}\n").as_bytes()).await?;
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let up = async {
        let _ = tokio::io::copy(&mut stdin, &mut write).await;
        let _ = write.shutdown().await;
    };
    let down = async {
        let _ = tokio::io::copy(&mut read, &mut stdout).await;
        let _ = stdout.flush().await;
    };
    // Done when the agent closes stdin or the task goes.
    tokio::select! {
        () = up => {}
        () = down => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn tool() -> ClaudeTool {
        ClaudeTool {
            name: "Edit".into(),
            description: "Edits a file.".into(),
            input_schema: json!({"type": "object", "properties": {"file_path": {"type": "string"}}}),
        }
    }

    async fn send(w: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>, v: Value) {
        let mut b = serde_json::to_vec(&v).unwrap();
        b.push(b'\n');
        w.write_all(&b).await.unwrap();
    }

    #[tokio::test]
    async fn tools_are_listed_and_their_calls_answered_by_the_daemon() {
        let (ours, theirs) = duplex(64 * 1024);
        let (calls, mut called) = mpsc::channel(4);
        let (read, write) = tokio::io::split(ours);
        tokio::spawn(serve(
            BufReader::new(read),
            write,
            Arc::new(vec![tool()]),
            calls,
        ));
        let (read, mut write) = tokio::io::split(theirs);
        let mut lines = BufReader::new(read).lines();
        let mut next = async || -> Value {
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap()
        };

        send(&mut write, json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}})).await;
        let init = next().await;
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        send(
            &mut write,
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
        send(
            &mut write,
            json!({"jsonrpc": "2.0", "id": 2, "method": "server/discover"}),
        )
        .await;
        assert_eq!(next().await["error"]["code"], METHOD_NOT_FOUND);
        send(
            &mut write,
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
        )
        .await;
        let list = next().await;
        assert_eq!(list["result"]["tools"][0]["name"], "Edit");
        assert_eq!(list["result"]["tools"][0]["inputSchema"]["type"], "object");

        send(
            &mut write,
            json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {
                "name": "Edit", "arguments": {"file_path": "/p/a.rs", "toolSummary": "edit a.rs"},
            }}),
        )
        .await;
        // Another call is served while the first waits for Claude Code.
        send(
            &mut write,
            json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "Nope"}}),
        )
        .await;
        let unknown = next().await;
        assert_eq!(unknown["id"], 5);
        assert_eq!(unknown["result"]["isError"], true);
        let call = called.recv().await.unwrap();
        assert_eq!(call.name, "Edit");
        assert_eq!(
            call.input,
            json!({"file_path": "/p/a.rs"}),
            "the schema's keys only"
        );
        call.reply
            .send(ToolOutcome {
                content: vec![json!({"type": "text", "text": "Edited."})],
                is_error: false,
            })
            .unwrap();
        let done = next().await;
        assert_eq!(done["id"], 4);
        assert_eq!(
            done["result"],
            json!({"content": [{"type": "text", "text": "Edited."}], "isError": false})
        );

        send(&mut write, json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "Edit", "arguments": {}}})).await;
        drop(called.recv().await.unwrap().reply);
        let lost = next().await;
        assert_eq!(lost["result"]["isError"], true);
    }

    #[tokio::test]
    async fn only_the_token_opens_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let (calls, _called) = mpsc::channel(4);
        let listening = listen(dir.path(), vec![tool()], calls).unwrap();
        let env = |k: &str| {
            listening
                .server
                .env
                .iter()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.clone())
                .unwrap()
        };
        let (path, token) = (env(SOCKET_ENV), env(TOKEN_ENV));
        assert_eq!(listening.server.args, [SUBCOMMAND]);
        let ask = async |first: &str| {
            let mut s = UnixStream::connect(&path).await.unwrap();
            s.write_all(
                format!("{first}\n{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}}\n")
                    .as_bytes(),
            )
            .await
            .unwrap();
            let mut got = String::new();
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                BufReader::new(s).read_line(&mut got),
            )
            .await;
            got
        };
        assert!(ask("wrong").await.is_empty());
        assert!(ask(&token).await.contains("\"result\":{}"));
        let file = PathBuf::from(&path);
        drop(listening);
        assert!(!file.exists());
    }
}
