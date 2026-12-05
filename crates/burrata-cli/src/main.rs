//! Thin CLI for the running Burrata app's local automation endpoint.
//!
//! The app writes an owner-only discovery file (`automation.json`, or the
//! read-scoped `automation-read.json`) holding a loopback URL and a bearer
//! token. This client reads it internally and never prints the token.

use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

const NOT_RUNNING: &str = "Burrata is not running or automation is disabled";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
struct Discovery {
    url: String,
    token: String,
}

/// Validated endpoint: loopback socket address plus the base path.
#[derive(Debug, PartialEq)]
struct Endpoint {
    host: String,
    port: u16,
    base_path: String,
}

fn parse_endpoint(url: &str) -> Result<Endpoint, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("automation URL must be plain http on loopback")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if authority.contains('@') || path.contains('?') || path.contains('#') {
        return Err("automation URL has unexpected components".into());
    }
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, tail) = v6.split_once(']').ok_or("invalid automation URL")?;
        (h.to_string(), tail.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (authority.to_string(), None),
        }
    };
    let loopback = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !loopback {
        return Err("refusing to connect to a non-loopback automation URL".into());
    }
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| "invalid automation port")?,
        None => 80,
    };
    Ok(Endpoint {
        host,
        port,
        base_path: path.trim_end_matches('/').to_string(),
    })
}

fn parse_discovery(bytes: &[u8]) -> Result<(Endpoint, String), String> {
    let d: Discovery =
        serde_json::from_slice(bytes).map_err(|_| "automation discovery file is malformed")?;
    if d.token.is_empty() {
        return Err("automation discovery file has no token".into());
    }
    Ok((parse_endpoint(&d.url)?, d.token))
}

fn default_data_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support")
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?)
    } else {
        match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(x) => PathBuf::from(x),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("org.burrata.discovery"))
}

fn resolve_endpoint(data_dir: &Path, read_only: bool) -> Result<(Endpoint, String), String> {
    let name = if read_only {
        "automation-read.json"
    } else {
        "automation.json"
    };
    let bytes = std::fs::read(data_dir.join(name)).map_err(|_| NOT_RUNNING.to_string())?;
    parse_discovery(&bytes)
}

// ---------- HTTP ----------

fn http(
    ep: &Endpoint,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let addr: SocketAddr = (ep.host.as_str(), ep.port)
        .to_socket_addrs()
        .map_err(|_| NOT_RUNNING.to_string())?
        .find(|a| a.ip().is_loopback())
        .ok_or("no loopback address for automation host")?;
    let mut stream =
        TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| NOT_RUNNING.to_string())?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!(
        "{method} {}{path} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Bearer {token}\r\nAccept: application/json\r\nConnection: close\r\n",
        ep.base_path, ep.host, ep.port
    );
    if body.is_some() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&payload);
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("request failed: {}", e.kind()))?;
    let mut raw = Vec::new();
    stream
        .take(MAX_RESPONSE as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("response failed: {}", e.kind()))?;
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Value), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("malformed HTTP status")?;
    let mut body = raw[split + 4..].to_vec();
    if head.contains("transfer-encoding: chunked") {
        body = dechunk(&body)?;
    }
    let value = serde_json::from_slice(&body).map_err(|_| "response was not valid JSON")?;
    Ok((status, value))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("bad chunked body")?;
        let size_text = String::from_utf8_lossy(&data[..eol]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| "bad chunk size")?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size + 2 {
            return Err("truncated chunked body".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

/// Interpret a call response envelope: Ok(result) or Err(message).
fn interpret_call(status: u16, body: &Value) -> Result<Value, String> {
    if status == 401 {
        return Err("unauthorized: the automation credentials were rejected".into());
    }
    if body["isError"].as_bool() == Some(true) {
        let e = &body["structuredContent"]["error"];
        let code = e["code"].as_str().unwrap_or("ERROR");
        let msg = e["message"]
            .as_str()
            .or_else(|| body["content"][0]["text"].as_str())
            .unwrap_or("tool call failed");
        return Err(format!("{code}: {msg}"));
    }
    if status >= 400 {
        return Err(format!("HTTP {status}"));
    }
    match body.pointer("/structuredContent/result") {
        Some(r) => Ok(r.clone()),
        None => Err("unexpected response shape".into()),
    }
}

// ---------- Requests ----------

#[derive(Debug, PartialEq)]
struct Call {
    tool: String,
    args: Value,
}

/// Parse `--arg key=value`: value is JSON when it parses as such, else a string.
fn parse_kv(s: &str) -> Result<(String, Value), String> {
    let (k, v) = s.split_once('=').ok_or("--arg expects key=value")?;
    if k.is_empty() {
        return Err("--arg key is empty".into());
    }
    let value = match serde_json::from_str::<Value>(v) {
        Ok(j) if !v.trim().is_empty() => j,
        _ => Value::String(v.to_string()),
    };
    Ok((k.to_string(), value))
}

fn build_generic(tool: &str, json_arg: Option<&str>, kvs: &[String]) -> Result<Call, String> {
    let mut map = match json_arg {
        Some(j) => match serde_json::from_str::<Value>(j).map_err(|e| format!("--json: {e}"))? {
            Value::Object(m) => m,
            _ => return Err("--json must be a JSON object".into()),
        },
        None => Map::new(),
    };
    for kv in kvs {
        let (k, v) = parse_kv(kv)?;
        map.insert(k, v);
    }
    Ok(Call {
        tool: tool.to_string(),
        args: Value::Object(map),
    })
}

#[derive(Debug, PartialEq)]
enum Action {
    Tools,
    Call(Call),
    Now,
}

struct Parsed {
    action: Action,
    raw: bool,
    read_only: bool,
    data_dir: Option<PathBuf>,
}

const USAGE: &str = "usage: burrata-cli [--read-only] [--raw] [--data-dir DIR] <command>
commands:
  tools                       list automation tools
  call <tool> [--json JSON] [--arg key=value ...]
  status | now | play | pause | next | prev
  queue [--limit N] | search <query> | history [--artist NAME] [--limit N]
  volume <0-100>";

fn parse_limit(v: &str) -> Result<u64, String> {
    v.parse::<u64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| "--limit must be a positive integer".to_string())
}

fn parse_args(args: &[String], env_data_dir: Option<String>) -> Result<Parsed, String> {
    let (mut raw, mut read_only) = (false, false);
    let mut data_dir = env_data_dir.filter(|s| !s.is_empty()).map(PathBuf::from);
    let mut rest: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--raw" => raw = true,
            "--read-only" => read_only = true,
            "--data-dir" => {
                data_dir = Some(PathBuf::from(it.next().ok_or("--data-dir needs a value")?))
            }
            _ => rest.push(a.clone()),
        }
    }
    let mut r = rest.into_iter();
    let cmd = r.next().ok_or(USAGE)?;
    let rest: Vec<String> = r.collect();
    let action = match cmd.as_str() {
        "tools" => Action::Tools,
        "now" => Action::Now,
        "call" => {
            let tool = rest.first().ok_or("call needs a tool name")?.clone();
            let (mut json_arg, mut kvs) = (None, Vec::new());
            let mut i = 1;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--json" => {
                        json_arg = Some(rest.get(i + 1).ok_or("--json needs a value")?.clone());
                        i += 2;
                    }
                    "--arg" => {
                        kvs.push(rest.get(i + 1).ok_or("--arg needs a value")?.clone());
                        i += 2;
                    }
                    other => return Err(format!("unexpected argument: {other}")),
                }
            }
            Action::Call(build_generic(&tool, json_arg.as_deref(), &kvs)?)
        }
        "status" => Action::Call(Call {
            tool: "get_app_status".into(),
            args: json!({"detail":"summary"}),
        }),
        "play" => simple("resume_playback"),
        "pause" => simple("pause_playback"),
        "next" => simple("next_track"),
        "prev" => simple("previous_track"),
        "queue" => {
            let limit = flag_value(&rest, "--limit")?
                .map(|v| parse_limit(&v))
                .transpose()?;
            Action::Call(Call {
                tool: "playback_state".into(),
                args: json!({"limit": limit.unwrap_or(50).min(200)}),
            })
        }
        "search" => {
            let q = rest.join(" ");
            if q.trim().is_empty() {
                return Err("search needs a query".into());
            }
            Action::Call(Call {
                tool: "search_library".into(),
                args: json!({"query": q}),
            })
        }
        "history" => {
            let artist = flag_value(&rest, "--artist")?;
            let limit = flag_value(&rest, "--limit")?
                .map(|v| parse_limit(&v))
                .transpose()?;
            let mut args = json!({"limit": limit.unwrap_or(25).min(100)});
            if let Some(a) = artist {
                args["query"] = json!(a);
            }
            Action::Call(Call {
                tool: "list_playback_history".into(),
                args,
            })
        }
        "volume" => {
            let n: f64 = rest
                .first()
                .and_then(|v| v.parse().ok())
                .filter(|n: &f64| n.is_finite() && (0.0..=100.0).contains(n))
                .ok_or("volume needs a number from 0 to 100")?;
            Action::Call(Call {
                tool: "set_volume".into(),
                args: json!({"volume": n / 100.0}),
            })
        }
        other => return Err(format!("unknown command: {other}\n{USAGE}")),
    };
    Ok(Parsed {
        action,
        raw,
        read_only,
        data_dir,
    })
}

fn simple(tool: &str) -> Action {
    Action::Call(Call {
        tool: tool.into(),
        args: json!({}),
    })
}

fn flag_value(rest: &[String], flag: &str) -> Result<Option<String>, String> {
    match rest.iter().position(|a| a == flag) {
        Some(i) => rest
            .get(i + 1)
            .cloned()
            .map(Some)
            .ok_or_else(|| format!("{flag} needs a value")),
        None => Ok(None),
    }
}

// ---------- Output ----------

fn compact_now(state: &Value) -> Value {
    let t = &state["track"];
    json!({
        "status": state["status"],
        "title": t["title"],
        "artist": t["artist"],
        "position": state["position"],
        "duration": t.get("duration").or_else(|| state.get("duration")).cloned().unwrap_or(Value::Null),
    })
}

fn print_value(v: &Value, raw: bool) {
    let s = if raw {
        v.to_string()
    } else {
        serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string())
    };
    println!("{s}");
}

fn call_tool(ep: &Endpoint, token: &str, call: &Call) -> Result<Value, String> {
    let body = json!({"name": call.tool, "arguments": call.args});
    let (status, resp) = http(ep, token, "POST", "/call", Some(&body))?;
    interpret_call(status, &resp)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let p = parse_args(&args, std::env::var("BURRATA_DATA_DIR").ok())?;
    let dir = p
        .data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or("cannot determine data directory; use --data-dir")?;
    let (ep, token) = resolve_endpoint(&dir, p.read_only)?;
    match p.action {
        Action::Tools => {
            let (status, resp) = http(&ep, &token, "GET", "/tools", None)?;
            if status == 401 {
                return Err("unauthorized: the automation credentials were rejected".into());
            }
            let tools = resp["tools"]
                .as_array()
                .ok_or("unexpected tools response")?;
            if p.raw {
                print_value(&Value::Array(tools.clone()), true);
            } else {
                for t in tools {
                    let desc = t["description"].as_str().unwrap_or("");
                    let first = desc.split(". ").next().unwrap_or(desc);
                    println!("{}\t{}", t["name"].as_str().unwrap_or("?"), first);
                }
            }
        }
        Action::Now => {
            // playback_state needs control scope; a read-only credential falls back to status.
            let call = if p.read_only {
                Call {
                    tool: "get_app_status".into(),
                    args: json!({"detail":"summary"}),
                }
            } else {
                Call {
                    tool: "playback_state".into(),
                    args: json!({"limit": 1}),
                }
            };
            let r = call_tool(&ep, &token, &call)?;
            let out = if p.read_only { r } else { compact_now(&r) };
            print_value(&out, p.raw);
        }
        Action::Call(call) => {
            if matches!(call.tool.as_str(), "next_track" | "previous_track") {
                let (_, resp) = http(&ep, &token, "GET", "/tools", None)?;
                let known = resp["tools"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|x| x["name"] == call.tool));
                if !known {
                    return Err(format!(
                        "this Burrata build exposes no automation tool for that action ({})",
                        call.tool
                    ));
                }
            }
            let r = call_tool(&ep, &token, &call)?;
            print_value(&r, p.raw);
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("burrata-cli: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    fn call_of(v: &[&str]) -> Call {
        match parse_args(&s(v), None).unwrap().action {
            Action::Call(c) => c,
            _ => panic!("not a call"),
        }
    }

    #[test]
    fn generic_call_merges_json_and_args() {
        let c = call_of(&[
            "call",
            "search_library",
            "--json",
            r#"{"query":"a","limit":5}"#,
            "--arg",
            "limit=7",
            "--arg",
            "name=x y",
            "--arg",
            "ok=true",
        ]);
        assert_eq!(c.tool, "search_library");
        assert_eq!(
            c.args,
            json!({"query":"a","limit":7,"name":"x y","ok":true})
        );
    }

    #[test]
    fn rejects_bad_json_and_args() {
        assert!(parse_args(&s(&["call", "t", "--json", "[1]"]), None).is_err());
        assert!(parse_args(&s(&["call", "t", "--arg", "novalue"]), None).is_err());
        assert!(parse_args(&s(&["call"]), None).is_err());
    }

    #[test]
    fn aliases_map_to_tools() {
        assert_eq!(call_of(&["status"]).args, json!({"detail":"summary"}));
        assert_eq!(call_of(&["pause"]).tool, "pause_playback");
        assert_eq!(call_of(&["play"]).tool, "resume_playback");
        let q = call_of(&["queue", "--limit", "10"]);
        assert_eq!(
            (q.tool.as_str(), q.args),
            ("playback_state", json!({"limit":10}))
        );
        assert_eq!(
            call_of(&["search", "pink", "floyd"]).args,
            json!({"query":"pink floyd"})
        );
        let h = call_of(&["history", "--artist", "Can", "--limit", "3"]);
        assert_eq!(h.tool, "list_playback_history");
        assert_eq!(h.args, json!({"limit":3,"query":"Can"}));
        assert_eq!(call_of(&["volume", "50"]).args, json!({"volume":0.5}));
        assert!(parse_args(&s(&["volume", "101"]), None).is_err());
        assert!(parse_args(&s(&["queue", "--limit", "0"]), None).is_err());
    }

    #[test]
    fn global_flags_and_env() {
        let p = parse_args(
            &s(&["--read-only", "--raw", "--data-dir", "/x", "tools"]),
            Some("/env".into()),
        )
        .unwrap();
        assert!(p.read_only && p.raw);
        assert_eq!(p.data_dir, Some(PathBuf::from("/x")));
        let p = parse_args(&s(&["tools"]), Some("/env".into())).unwrap();
        assert_eq!(p.data_dir, Some(PathBuf::from("/env")));
    }

    #[test]
    fn discovery_fixture_parses() {
        let fixture = br#"{"url":"http://127.0.0.1:43123/automation","token":"fixture-token"}"#;
        let (ep, tok) = parse_discovery(fixture).unwrap();
        assert_eq!(
            ep,
            Endpoint {
                host: "127.0.0.1".into(),
                port: 43123,
                base_path: "/automation".into()
            }
        );
        assert_eq!(tok, "fixture-token");
        assert!(parse_discovery(br#"{"url":"http://127.0.0.1:1/a","token":""}"#).is_err());
        assert!(parse_discovery(b"nope").is_err());
    }

    #[test]
    fn loopback_validation() {
        assert!(parse_endpoint("http://localhost:1/automation").is_ok());
        assert!(parse_endpoint("http://[::1]:9/automation").is_ok());
        assert!(parse_endpoint("http://127.0.0.1:9").is_ok());
        assert!(parse_endpoint("http://10.0.0.5:9/automation").is_err());
        assert!(parse_endpoint("http://example.com:9/automation").is_err());
        assert!(parse_endpoint("http://127.0.0.1@evil.com:9/a").is_err());
        assert!(parse_endpoint("https://127.0.0.1:9/a").is_err());
        assert!(parse_endpoint("http://127.0.0.1:9/a?x=1").is_err());
    }

    #[test]
    fn response_envelopes() {
        let ok = json!({"content":[],"structuredContent":{"result":{"a":1}},"isError":false});
        assert_eq!(interpret_call(200, &ok).unwrap(), json!({"a":1}));
        let err =
            json!({"isError":true,"structuredContent":{"error":{"code":"BUSY","message":"later"}}});
        assert_eq!(interpret_call(200, &err).unwrap_err(), "BUSY: later");
        assert!(interpret_call(401, &json!({}))
            .unwrap_err()
            .contains("unauthorized"));
    }

    #[test]
    fn http_parsing_and_chunks() {
        let r = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        assert_eq!(parse_http_response(r).unwrap(), (200, json!({"a":1})));
        let c = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(c).unwrap(), (200, json!({"a":1})));
    }

    #[test]
    fn missing_discovery_reports_not_running() {
        let e = resolve_endpoint(Path::new("/nonexistent-burrata-dir"), false).unwrap_err();
        assert_eq!(e, NOT_RUNNING);
    }
}
