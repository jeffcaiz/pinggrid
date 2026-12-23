use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::alerts::AlertStatus;
use crate::config::Config;
use crate::store::StoreHandle;

pub struct App {
    pub cfg: Config,
    pub store: StoreHandle,
    pub alerts: Arc<Mutex<HashMap<String, AlertStatus>>>,
}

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
    let (method, target) = match (parts.next(), parts.next()) {
        (Some(m), Some(t)) => (m, t),
        _ => return respond(&mut stream, 405, "text/plain", b"method not allowed", None).await,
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
    let cors = if path.starts_with("/api/") { app.cfg.cors_origin.as_deref() } else { None };
    if method == "OPTIONS" {
        if cors.is_some() && path.starts_with("/api/") {
            return respond(&mut stream, 204, "text/plain", b"", cors).await;
        }
        return respond(&mut stream, 405, "text/plain", b"method not allowed", None).await;
    }
    if method != "GET" {
        return respond(&mut stream, 405, "text/plain", b"method not allowed", None).await;
    }
    let (status, ctype, body): (u16, &'static str, Vec<u8>) = match path {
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
        p if p.starts_with("/api/") => (404, "text/plain", b"not found".to_vec()),
        p => static_file(&app.cfg.ui_dir(), p),
    };
    respond(&mut stream, status, ctype, &body, cors).await
}


fn static_file(root: &std::path::Path, url_path: &str) -> (u16, &'static str, Vec<u8>) {
    let rel = url_path.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let mut path = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') || seg.contains('\0') {
            return (404, "text/plain", b"not found".to_vec());
        }
        path.push(seg);
    }
    const MAX_UI_FILE: u64 = 2 * 1024 * 1024;
    if !matches!(std::fs::metadata(&path), Ok(m) if m.is_file() && m.len() <= MAX_UI_FILE) {
        return (404, "text/plain", b"not found".to_vec());
    }
    match std::fs::read(&path) {
        Ok(bytes) => {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let ctype = match ext.as_str() {
                "html" => "text/html; charset=utf-8",
                "js" => "text/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "ico" => "image/x-icon",
                "json" => "application/json",
                _ => "application/octet-stream",
            };
            (200, ctype, bytes)
        }
        Err(_) => (404, "text/plain", b"UI not installed (set ui_dir or install pinggrid-ui)\n".to_vec()),
    }
}

async fn respond(stream: &mut TcpStream, status: u16, ctype: &str, body: &[u8], cors: Option<&str>) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(origin) = cors {
        head.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\nVary: Origin\r\nAccess-Control-Allow-Headers: Authorization\r\nAccess-Control-Allow-Methods: GET, OPTIONS\r\n"
        ));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn authorized(cfg: &Config, auth: Option<&str>, query: &HashMap<String, String>) -> bool {
    let Some(token) = cfg.token.as_deref() else { return true };
    if let Some(v) = auth {
        if v.strip_prefix("Bearer ").map(|t| token_eq(t, token)).unwrap_or(false) {
            return true;
        }
    }
    query.get("token").map(|t| token_eq(t, token)).unwrap_or(false)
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
    let alerts = app.alerts.lock().unwrap();
    let mut groups: Vec<String> = Vec::new();
    let mut items = Vec::new();
    for (name, group) in &store.order {
        if !groups.contains(group) {
            groups.push(group.clone());
        }
        let (last, loss, median, recv, sent, min, max) = store
            .get(name)
            .and_then(|s| s.raw.back())
            .map(|b| {
                (
                    b.ts,
                    100.0 * (1.0 - b.recv as f32 / b.sent.max(1) as f32),
                    b.median,
                    b.recv,
                    b.sent,
                    b.min,
                    b.max,
                )
            })
            .unwrap_or((0, 100.0, 0, 0, 0, 0, 0));
        let (address, probe) = app
            .cfg
            .target
            .iter()
            .find(|t| t.name == *name)
            .map(|t| (t.address.clone(), format!("{:?}", t.probe).to_lowercase()))
            .unwrap_or_default();
        let st = alerts.get(name).copied().unwrap_or_default();
        items.push(json!({
            "name": name,
            "group": group,
            "address": address,
            "probe": probe,
            "last": last,
            "loss_pct": loss,
            "median_us": median,
            "min_us": min,
            "max_us": max,
            "sent": sent,
            "recv": recv,
            "alerting": st.firing,
            "alert_since": if st.firing { st.since } else { 0 },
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
