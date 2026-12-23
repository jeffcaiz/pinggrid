use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::config::Config;
use crate::store::StoreHandle;

pub struct App {
    pub cfg: Config,
    pub store: StoreHandle,
}

const INDEX: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLE: &str = include_str!("../ui/style.css");

pub async fn serve(listener: TcpListener, app: Arc<App>) {
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let app = app.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(10), handle(stream, app)).await;
        });
    }
}

async fn handle(mut stream: TcpStream, app: Arc<App>) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    while buf.len() < 8192 {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.split("\r\n");
    let req = lines.next().unwrap_or("");
    let mut parts = req.split_whitespace();
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return respond(&mut stream, 405, "text/plain", b"method not allowed").await;
    };
    let mut auth: Option<String> = None;
    for l in lines {
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("authorization") {
                auth = Some(v.trim().to_string());
            }
        }
    }
    let (path, qs) = target.split_once('?').unwrap_or((target, ""));
    let q = parse_query(qs);
    let (status, ctype, body): (u16, &'static str, Vec<u8>) = match path {
        "/" => (200, "text/html; charset=utf-8", INDEX.as_bytes().to_vec()),
        "/app.js" => (200, "text/javascript; charset=utf-8", APP_JS.as_bytes().to_vec()),
        "/style.css" => (200, "text/css; charset=utf-8", STYLE.as_bytes().to_vec()),
        "/api/targets" => {
            if !authorized(&app.cfg, auth.as_deref(), &q) {
                (401, "text/plain", b"unauthorized".to_vec())
            } else {
                (200, "application/json", targets_json(&app).into_bytes())
            }
        }
        "/api/series" => {
            if !authorized(&app.cfg, auth.as_deref(), &q) {
                (401, "text/plain", b"unauthorized".to_vec())
            } else {
                match series_json(&app, &q) {
                    Ok(j) => (200, "application/json", j.into_bytes()),
                    Err((code, msg)) => (code, "text/plain", msg.as_bytes().to_vec()),
                }
            }
        }
        _ => (404, "text/plain", b"not found".to_vec()),
    };
    respond(&mut stream, status, ctype, &body).await
}

async fn respond(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

fn authorized(cfg: &Config, auth: Option<&str>, query: &HashMap<String, String>) -> bool {
    let Some(token) = cfg.token.as_deref() else { return true };
    if let Some(v) = auth {
        if v.strip_prefix("Bearer ").map(|t| t == token).unwrap_or(false) {
            return true;
        }
    }
    query.get("token").map(|t| t == token).unwrap_or(false)
}

fn parse_query(s: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in s.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        m.insert(decode(k), decode(v));
    }
    m
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                    out.push(h << 4 | l);
                    i += 3;
                } else {
                    out.push(b[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn targets_json(app: &App) -> String {
    let store = app.store.lock().unwrap();
    let mut groups: Vec<String> = Vec::new();
    let mut items = Vec::new();
    for (name, group) in &store.order {
        if !groups.contains(group) {
            groups.push(group.clone());
        }
        let (last, loss, median, recv) = store
            .get(name)
            .and_then(|s| s.raw.back())
            .map(|b| (b.ts, 100.0 * (1.0 - b.recv as f32 / b.sent.max(1) as f32), b.median, b.recv))
            .unwrap_or((0, 100.0, 0, 0));
        items.push(json!({
            "name": name,
            "group": group,
            "last": last,
            "loss_pct": loss,
            "median_us": median,
            "recv": recv,
        }));
    }
    json!({"groups": groups, "targets": items}).to_string()
}

fn series_json(app: &App, q: &HashMap<String, String>) -> Result<String, (u16, &'static str)> {
    let Some(name) = q.get("name") else {
        return Err((400, "missing name"));
    };
    let bucket = q.get("bucket").map(String::as_str).unwrap_or("raw");
    let store = app.store.lock().unwrap();
    let Some(s) = store.get(name) else {
        return Err((404, "unknown target"));
    };
    let points: Vec<serde_json::Value> = if bucket == "raw" {
        s.raw
            .iter()
            .map(|b| {
                json!([b.ts, b.median, b.min, b.max, 100.0 * (1.0 - b.recv as f32 / b.sent.max(1) as f32)])
            })
            .collect()
    } else {
        match s.buckets(bucket) {
            Some(bs) => bs
                .iter()
                .map(|b| json!([b.ts, b.median(), if b.min > 0 { b.min } else { 0 }, b.max, 100.0 * b.loss()]))
                .collect(),
            None => return Err((400, "bad bucket")),
        }
    };
    Ok(json!({"name": name, "bucket": bucket, "points": points}).to_string())
}
