//! Minimal MCP server over stdio (JSON-RPC 2.0, one message per line). One tool: `gltf_validate`.

use crate::json::{self, Value};
use crate::report::q;
use crate::{Options, validate_path};
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;

const PROTOCOL_VERSION: &str = "2025-06-18";
/// Revisions this server can speak (it only offers tools, which all three define alike). A
/// client asking for anything else is answered with the newest, as the specification says.
const SUPPORTED_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// Longest request line accepted. A request holds a method and a path, never megabytes.
const MAX_LINE: u64 = 1 << 20;

const TOOLS: &str = r#"[{"name":"gltf_validate","description":"Validate a .glb/.gltf file against glTF 2.0. Returns a JSON report: issues with code, severity (0 error,1 warning,2 info,3 hint) and JSON pointer.","inputSchema":{"type":"object","properties":{"path":{"type":"string","description":"absolute, or relative to the server root"},"strict":{"type":"boolean","description":"fail on warnings"}},"required":["path"]}}]"#;

/// Serve until stdin closes. `root` limits which files the tool may read.
pub fn serve(root: Option<PathBuf>) -> std::io::Result<()> {
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout().lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // Read at most MAX_LINE + 1 bytes of a line, so a client cannot make the server
        // buffer an endless one.
        let n = (&mut input).take(MAX_LINE + 1).read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Ok(());
        }
        let reply = if buf.len() as u64 > MAX_LINE && buf.last() != Some(&b'\n') {
            // Drop the rest of the oversized line, then say so.
            let mut rest = Vec::new();
            loop {
                rest.clear();
                let m = (&mut input).take(MAX_LINE).read_until(b'\n', &mut rest)?;
                if m == 0 || rest.last() == Some(&b'\n') {
                    break;
                }
            }
            Some(error_reply("null", -32600, "Request too large"))
        } else {
            match std::str::from_utf8(&buf) {
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => handle(line.trim_end_matches(['\r', '\n']), root.as_ref()),
                Err(_) => Some(error_reply("null", -32700, "Parse error")),
            }
        };
        if let Some(reply) = reply {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
}

/// Handles one JSON-RPC message; returns the reply line, or `None` for notifications.
pub fn handle(line: &str, root: Option<&PathBuf>) -> Option<String> {
    let arena = json::Arena::default();
    let msg = match json::parse(line, &arena) {
        Ok(m) => m,
        Err(_) => return Some(error_reply("null", -32700, "Parse error")),
    };
    if msg.as_object().is_none() {
        // Batches and bare values are not requests this server takes.
        return Some(error_reply("null", -32600, "Invalid Request"));
    }
    let id = match msg.get("id") {
        None => return None, // notification, e.g. notifications/initialized
        Some(Value::Number(n)) if n.value.is_finite() => format!("{}", n.value),
        Some(Value::String(s)) => q(s),
        Some(_) => "null".to_string(),
    };
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "initialize" => {
            let version = msg
                .get("params")
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|v| SUPPORTED_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSION);
            format!(
                r#"{{"protocolVersion":{},"capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"nitpick","version":"{}"}}}}"#,
                q(version),
                env!("CARGO_PKG_VERSION")
            )
        }
        "ping" => "{}".to_string(),
        "tools/list" => format!(r#"{{"tools":{TOOLS}}}"#),
        "tools/call" => {
            let name = msg.get("params").and_then(|p| p.get("name")).and_then(Value::as_str);
            if name != Some("gltf_validate") {
                // A protocol error, not a tool result: the tool does not exist.
                return Some(error_reply(&id, -32602, "Unknown tool"));
            }
            call(msg.get("params"), root)
        }
        _ => return Some(error_reply(&id, -32601, "Method not found")),
    };
    Some(format!(
        r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#
    ))
}

fn call(params: Option<&Value>, root: Option<&PathBuf>) -> String {
    let tool_result = |text: &str, is_error: bool| {
        format!(
            r#"{{"content":[{{"type":"text","text":{}}}],"isError":{is_error}}}"#,
            q(text)
        )
    };
    let params = params.unwrap_or(&Value::Null);
    let args = params.get("arguments").unwrap_or(&Value::Null);
    let Some(path) = args.get("path").and_then(Value::as_str) else {
        return tool_result("Missing required argument 'path'.", true);
    };
    let strict = args.get("strict").and_then(Value::as_bool).unwrap_or(false);
    // A relative path means "inside the root", wherever the server happens to be running.
    let asked = std::path::Path::new(path);
    let full = match root {
        Some(r) if asked.is_relative() => r.join(asked),
        _ => asked.to_path_buf(),
    };
    match validate_path(&full, root.cloned(), &Options::default()) {
        Ok(mut report) => {
            report.uri = path.to_string(); // as the client named it
            tool_result(&report.to_json(), !report.passes(strict))
        }
        Err(e) => tool_result(&e.replace(&full.display().to_string(), path), true),
    }
}

fn error_reply(id: &str, code: i32, message: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":{}}}}}"#,
        q(message)
    )
}
