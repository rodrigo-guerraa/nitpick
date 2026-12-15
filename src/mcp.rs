//! Minimal MCP server over stdio (JSON-RPC 2.0, one message per line). One tool: `gltf_validate`.

use crate::json::{self, Value};
use crate::report::q;
use crate::{Options, validate_path};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const PROTOCOL_VERSION: &str = "2025-06-18";

const TOOLS: &str = r#"[{"name":"gltf_validate","description":"Validate a .glb/.gltf file against glTF 2.0. Returns a JSON report: issues with code, severity (0 error,1 warning,2 info,3 hint) and JSON pointer.","inputSchema":{"type":"object","properties":{"path":{"type":"string"},"strict":{"type":"boolean","description":"fail on warnings"}},"required":["path"]}}]"#;

/// Serve until stdin closes. `root` limits which files the tool may read.
pub fn serve(root: Option<PathBuf>) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle(&line, root.as_ref()) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Handles one JSON-RPC message; returns the reply line, or `None` for notifications.
pub fn handle(line: &str, root: Option<&PathBuf>) -> Option<String> {
    let arena = json::Arena::default();
    let msg = match json::parse(line, &arena) {
        Ok(m) => m,
        Err(_) => return Some(error_reply("null", -32700, "Parse error")),
    };
    let id = match msg.get("id") {
        None => return None, // notification, e.g. notifications/initialized
        Some(Value::Number(n)) => format!("{}", n.value),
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
                .unwrap_or(PROTOCOL_VERSION);
            format!(
                r#"{{"protocolVersion":{},"capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"nitpick","version":"{}"}}}}"#,
                q(version),
                env!("CARGO_PKG_VERSION")
            )
        }
        "ping" => "{}".to_string(),
        "tools/list" => format!(r#"{{"tools":{TOOLS}}}"#),
        "tools/call" => call(msg.get("params"), root),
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
    if params.get("name").and_then(Value::as_str) != Some("gltf_validate") {
        return tool_result("Unknown tool.", true);
    }
    let args = params.get("arguments").unwrap_or(&Value::Null);
    let Some(path) = args.get("path").and_then(Value::as_str) else {
        return tool_result("Missing required argument 'path'.", true);
    };
    let strict = args.get("strict").and_then(Value::as_bool).unwrap_or(false);
    match validate_path(path.as_ref(), root.cloned(), &Options::default()) {
        Ok(report) => tool_result(&report.to_json(), !report.passes(strict)),
        Err(e) => tool_result(&e, true),
    }
}

fn error_reply(id: &str, code: i32, message: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":{}}}}}"#,
        q(message)
    )
}
