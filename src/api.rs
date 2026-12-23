use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::alerts::AlertStatus;
use crate::config::{parse_dur, Config};
use crate::store::{Series, StoreHandle};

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
    let pairs = parse_query_pairs(qs);
    let q: HashMap<String, String> = pairs.iter().cloned().collect();
    let names: Vec<String> = pairs
        .iter()
        .filter(|(k, _)| k == "name")
        .map(|(_, v)| v.clone())
        .collect();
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
        "/api/status" => {
            if !authorized(&app.cfg, auth.as_deref(), &q) {
                (401, "text/plain", b"unauthorized".to_vec())
            } else {
                (200, "application/json", status_json(&app).into_bytes())
            }
        }
        "/api/series" => {
            if !authorized(&app.cfg, auth.as_deref(), &q) {
                (401, "text/plain", b"unauthorized".to_vec())
            } else {
                match series_json(&app, &q, &names) {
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

fn parse_query_pairs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in s.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.push((decode(k), decode(v)));
    }
    out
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

struct TargetSnapshot {
    name: String,
    group: String,
    last: u64,
    loss: f32,
    median: u32,
    recv: u16,
    sent: u16,
    min: u32,
    max: u32,
    last_complete: u64,
    error: Option<String>,
    error_at: u64,
}

fn targets_json(app: &App) -> String {
    let snapshots: Vec<TargetSnapshot> = {
        let store = app.store.lock().unwrap();
        store
            .order
            .iter()
            .map(|(name, group)| {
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
                let (error, error_at) = store
                    .health(name)
                    .and_then(|h| h.last_error.clone().map(|e| (Some(e), h.error_at)))
                    .unwrap_or((None, 0));
                TargetSnapshot {
                    name: name.clone(),
                    group: group.clone(),
                    last,
                    loss,
                    median,
                    recv,
                    sent,
                    min,
                    max,
                    last_complete: store.last_complete(name),
                    error,
                    error_at,
                }
            })
            .collect()
    };
    let alerts = app.alerts.lock().unwrap();
    let groups: Vec<String> = {
        let mut g = Vec::new();
        for s in &snapshots {
            if !g.contains(&s.group) {
                g.push(s.group.clone());
            }
        }
        g
    };
    let now = now_s();
    let mut items = Vec::new();
    for s in snapshots {
        let tcfg = app.cfg.target.iter().find(|t| t.name == s.name);
        let (address, probe) = tcfg
            .map(|t| (t.address.clone(), format!("{:?}", t.probe).to_lowercase()))
            .unwrap_or_default();
        let interval_s = tcfg
            .and_then(|t| t.interval.as_deref())
            .and_then(|v| parse_dur(v).ok())
            .or_else(|| parse_dur(&app.cfg.probe.interval).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(20.0);
        let timeout_s = tcfg
            .and_then(|t| t.timeout.as_deref())
            .and_then(|v| parse_dur(v).ok())
            .or_else(|| parse_dur(&app.cfg.probe.timeout).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(2.0);
        let activity = if s.last_complete > 0 { s.last_complete } else { s.last };
        let stale = s.last > 0
            && now > activity.saturating_add((interval_s * 2.0 + timeout_s + 5.0).ceil() as u64);
        let st = alerts.get(&s.name).copied().unwrap_or_default();
        items.push(json!({
            "name": s.name,
            "group": s.group,
            "address": address,
            "probe": probe,
            "last": s.last,
            "last_complete": s.last_complete,
            "interval_s": interval_s,
            "timeout_s": timeout_s,
            "stale": stale,
            "error": s.error,
            "error_at": s.error_at,
            "loss_pct": s.loss,
            "median_us": s.median,
            "min_us": s.min,
            "max_us": s.max,
            "sent": s.sent,
            "recv": s.recv,
            "alerting": st.firing,
            "alert_since": if st.firing { st.since } else { 0 },
        }));
    }
    json!({"groups": groups, "targets": items}).to_string()
}

fn snapshot_points(s: &Series, bucket: &str) -> Result<Vec<(u64, u32, u32, u32, f32)>, (u16, &'static str)> {
    let mut out = Vec::new();
    if bucket == "raw" {
        for b in &s.raw {
            out.push((
                b.ts,
                b.median,
                b.min,
                b.max,
                100.0 * (1.0 - b.recv as f32 / b.sent.max(1) as f32),
            ));
        }
    } else {
        let bs = s.buckets(bucket).ok_or((400, "bad bucket"))?;
        for b in bs {
            out.push((
                b.ts,
                b.median(),
                if b.min > 0 { b.min } else { 0 },
                b.max,
                100.0 * b.loss(),
            ));
        }
    }
    Ok(out)
}

fn points_json(points: &[(u64, u32, u32, u32, f32)]) -> Vec<serde_json::Value> {
    points
        .iter()
        .map(|&(ts, med, min, max, loss)| json!([ts, med, min, max, loss]))
        .collect()
}

fn series_json(app: &App, q: &HashMap<String, String>, names: &[String]) -> Result<String, (u16, &'static str)> {
    let bucket = q.get("bucket").map(String::as_str).unwrap_or("raw");
    if !matches!(bucket, "raw" | "1m" | "5m" | "1h") {
        return Err((400, "bad bucket"));
    }
    if q.get("batch").map(|v| v == "1").unwrap_or(false) {
        let mut map = serde_json::Map::new();
        for name in names {
            let points = {
                let store = app.store.lock().unwrap();
                match store.get(name) {
                    Some(s) => Some(snapshot_points(s, bucket)?),
                    None => None,
                }
            };
            map.insert(
                name.clone(),
                match points {
                    Some(p) => json!({"points": points_json(&p)}),
                    None => json!({"error": "unknown target"}),
                },
            );
        }
        return Ok(json!({"bucket": bucket, "series": map}).to_string());
    }
    let Some(name) = q.get("name").or_else(|| names.first()) else {
        return Err((400, "missing name"));
    };
    let points = {
        let store = app.store.lock().unwrap();
        match store.get(name) {
            Some(s) => snapshot_points(s, bucket)?,
            None => return Err((404, "unknown target")),
        }
    };
    Ok(json!({"name": name, "bucket": bucket, "points": points_json(&points)}).to_string())
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}


struct StatusTarget {
    name: String,
    group: String,
    last: u64,
    last_complete: u64,
    loss: f32,
    median: u32,
    recv: u16,
    sent: u16,
    error: Option<String>,
    error_at: u64,
    resolved_ip: Option<String>,
}

fn status_json(app: &App) -> String {
    let (snapshots, uptime_s, storage_stats, delivery_stats) = {
        let store = app.store.lock().unwrap();
        let snaps: Vec<StatusTarget> = store
            .order
            .iter()
            .map(|(name, group)| {
                let (last, loss, median, recv, sent) = store
                    .get(name)
                    .and_then(|s| s.raw.back())
                    .map(|b| {
                        (
                            b.ts,
                            100.0 * (1.0 - b.recv as f32 / b.sent.max(1) as f32),
                            b.median,
                            b.recv,
                            b.sent,
                        )
                    })
                    .unwrap_or((0, 100.0, 0, 0, 0));
                let health = store.health(name);
                StatusTarget {
                    name: name.clone(),
                    group: group.clone(),
                    last,
                    last_complete: store.last_complete(name),
                    loss,
                    median,
                    recv,
                    sent,
                    error: health.and_then(|h| h.last_error.clone()),
                    error_at: health.map(|h| h.error_at).unwrap_or(0),
                    resolved_ip: health.and_then(|h| h.resolved_ip.map(|ip| ip.to_string())),
                }
            })
            .collect();
        (
            snaps,
            store.uptime_s(),
            store.storage_stats(),
            store.alert_delivery(),
        )
    };
    let firing = app
        .alerts
        .lock()
        .unwrap()
        .values()
        .filter(|s| s.firing)
        .count();
    let now = now_s();
    let (mut ok, mut warn, mut down, mut stale_n, mut err_n, mut idle) = (0, 0, 0, 0, 0, 0);
    let mut items = Vec::new();
    for s in snapshots {
        let tcfg = app.cfg.target.iter().find(|t| t.name == s.name);
        let (address, probe) = tcfg
            .map(|t| (t.address.clone(), format!("{:?}", t.probe).to_lowercase()))
            .unwrap_or_default();
        let interval_s = tcfg
            .and_then(|t| t.interval.as_deref())
            .and_then(|v| parse_dur(v).ok())
            .or_else(|| parse_dur(&app.cfg.probe.interval).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(20.0);
        let timeout_s = tcfg
            .and_then(|t| t.timeout.as_deref())
            .and_then(|v| parse_dur(v).ok())
            .or_else(|| parse_dur(&app.cfg.probe.timeout).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(2.0);
        let activity = if s.last_complete > 0 { s.last_complete } else { s.last };
        let stale = s.last > 0
            && now > activity.saturating_add((interval_s * 2.0 + timeout_s + 5.0).ceil() as u64);
        let state = if s.error.is_some() {
            err_n += 1;
            "error"
        } else if s.last == 0 {
            idle += 1;
            "idle"
        } else if stale {
            stale_n += 1;
            "stale"
        } else if s.recv == 0 {
            down += 1;
            "down"
        } else if s.loss > 0.0 {
            warn += 1;
            "warn"
        } else {
            ok += 1;
            "ok"
        };
        let eg = tcfg.and_then(|t| t.egress.as_ref());
        let st = app.alerts.lock().unwrap().get(&s.name).copied().unwrap_or_default();
        items.push(json!({
            "name": s.name,
            "group": s.group,
            "probe": probe,
            "address": address,
            "resolved_ip": s.resolved_ip,
            "egress": {
                "device": eg.and_then(|e| e.device.clone()),
                "mark": eg.and_then(|e| e.mark),
                "dscp": eg.and_then(|e| e.dscp),
                "tos": eg.and_then(|e| e.tos),
                "source": eg.and_then(|e| e.source.clone()),
            },
            "last": s.last,
            "last_complete": s.last_complete,
            "interval_s": interval_s,
            "timeout_s": timeout_s,
            "stale": stale,
            "error": s.error,
            "error_at": s.error_at,
            "sent": s.sent,
            "recv": s.recv,
            "loss_pct": s.loss,
            "median_us": s.median,
            "alerting": st.firing,
            "alert_since": if st.firing { st.since } else { 0 },
            "state": state,
        }));
    }
    let (flush_interval_s, fsync) = app
        .cfg
        .storage
        .parsed()
        .map(|p| (p.0.as_secs_f64(), p.1))
        .unwrap_or((60.0, true));
    let storage_json = match storage_stats {
        Some(s) => json!({
            "enabled": app.cfg.storage.dir.is_some(),
            "dir": app.cfg.storage.dir,
            "flush_interval_s": flush_interval_s,
            "fsync": fsync,
            "last_flush_at": s.last_flush_at,
            "last_flush_ok": s.last_flush_ok,
            "last_flush_error": s.last_flush_error,
            "pending_bytes": s.pending_bytes,
            "deferred_bytes": s.deferred_bytes,
            "last_sweep_at": s.last_sweep_at,
        }),
        None => json!({
            "enabled": false,
            "dir": app.cfg.storage.dir,
            "flush_interval_s": flush_interval_s,
            "fsync": fsync,
            "last_flush_at": 0,
            "last_flush_ok": false,
            "last_flush_error": null,
            "pending_bytes": 0,
            "deferred_bytes": 0,
            "last_sweep_at": 0,
        }),
    };
    let d = delivery_stats;
    let alerts_json = json!({
        "webhook_configured": app.cfg.alert.webhook.is_some(),
        "firing": firing,
        "enabled": d.as_ref().map(|d| d.enabled).unwrap_or(false),
        "last_ok_at": d.as_ref().map(|d| d.last_ok_at).unwrap_or(0),
        "last_error": d.as_ref().and_then(|d| d.last_error.clone()),
        "last_error_at": d.as_ref().map(|d| d.last_error_at).unwrap_or(0),
        "attempts": d.as_ref().map(|d| d.attempts).unwrap_or(0),
        "failures": d.as_ref().map(|d| d.failures).unwrap_or(0),
    });
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "now": now,
        "uptime_s": uptime_s,
        "targets": {
            "total": items.len(),
            "ok": ok,
            "warn": warn,
            "down": down,
            "stale": stale_n,
            "error": err_n,
            "idle": idle,
            "alerting": firing,
            "items": items,
        },
        "storage": storage_json,
        "alerts": alerts_json,
    })
    .to_string()
}
