use super::*;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn run(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5), test)
                .await
                .expect("loopback service timed out");
        });
}

#[test]
fn api_requires_token_and_returns_raw_series() {
    run(async {
        let mut cfg = config(TARGET);
        cfg.token = Some("test-token".into());
        let store = store::Store::new(&cfg.specs().unwrap(), None, Default::default(), None);
        store.lock().unwrap().push("edge", sample(120, 15));
        let app = Arc::new(api::App {
            cfg,
            store,
            alerts: Default::default(),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(api::serve(listener, app));
        for (query, token, status) in [
            ("name=edge", "", 401),
            ("name=edge", "wrong", 401),
            ("name=missing", "test-token", 404),
            ("name=edge&bucket=bad", "test-token", 400),
            ("name=edge&bucket=raw", "test-token", 200),
        ] {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let auth = if token.is_empty() {
                String::new()
            } else {
                format!("Authorization: Bearer {token}\r\n")
            };
            let req = format!("GET /api/series?{query} HTTP/1.1\r\nHost: localhost\r\n{auth}\r\n");
            stream.write_all(req.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            assert_eq!(
                head.split_whitespace().nth(1).unwrap(),
                status.to_string(),
                "{query}"
            );
            if status == 200 {
                let json: Value = serde_json::from_str(body).unwrap();
                let point = &json["points"][0];
                assert_eq!(point[0], 120);
                assert_eq!(point[1], 1200);
                assert_eq!(point[4].as_f64(), Some(25.0));
            }
        }
        task.abort();
    });
}

async fn webhook(listener: &TcpListener) -> Value {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut bytes = Vec::new();
    let mut buf = [0; 1024];
    let event = loop {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "incomplete webhook");
        bytes.extend_from_slice(&buf[..n]);
        let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = std::str::from_utf8(&bytes[..pos]).unwrap();
        let len: usize = head
            .lines()
            .find_map(|s| s.strip_prefix("Content-Length: "))
            .unwrap()
            .parse()
            .unwrap();
        if bytes.len() >= pos + 4 + len {
            break serde_json::from_slice(&bytes[pos + 4..pos + 4 + len]).unwrap();
        }
    };
    stream
        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    event
}

#[test]
fn alert_requires_consecutive_bad_and_good_cycles() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = config(&format!(
            r#"
[alert]
webhook = "http://{}/test"
loss_pct = 50
for_cycles = 2
recover_cycles = 2
{TARGET}"#,
            listener.local_addr().unwrap()
        ));
        let handle = alerts::start(&cfg.specs().unwrap(), &cfg, Arc::new(vec![]))
            .unwrap()
            .unwrap();
        // Interleaved good and bad cycles reset both streaks.
        for (i, recv) in [10, 20, 10, 10, 20, 10, 20, 20].into_iter().enumerate() {
            handle
                .tx
                .send(("edge".into(), sample(100 + i as u64 * 20, recv)))
                .unwrap();
        }
        let firing = webhook(&listener).await;
        assert_eq!(firing["event"], "firing");
        assert_eq!(firing["time"], 160);
        assert_eq!(firing["reason"], "loss_pct");
        let resolved = webhook(&listener).await;
        assert_eq!(resolved["event"], "resolved");
        assert_eq!(resolved["time"], 240);
        assert_eq!(resolved["duration_s"], 80);
        assert!(!handle.status.lock().unwrap().contains_key("edge"));
    });
}


async fn read_request_head(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = stream.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

async fn wait_for(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition was not reached in time");
}

async fn read_event(stream: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "incomplete webhook");
        bytes.extend_from_slice(&buf[..n]);
        let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = std::str::from_utf8(&bytes[..pos]).unwrap();
        let len: usize = head
            .lines()
            .find_map(|s| s.strip_prefix("Content-Length: "))
            .unwrap()
            .parse()
            .unwrap();
        if bytes.len() >= pos + 4 + len {
            return serde_json::from_slice(&bytes[pos + 4..pos + 4 + len]).unwrap();
        }
    }
}

async fn http_get_raw(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

#[test]
fn api_exposes_freshness_error_and_batch_series() {
    run(async {
        let cfg = config(
            r#"
[probe]
interval = "10s"
timeout = "1s"
[[target]]
name = "edge"
address = "example.test"
probe = "icmp"
[[target]]
name = "other"
address = "example.test"
probe = "icmp"
"#,
        );
        let specs = cfg.specs().unwrap();
        let now = probe::cycle_ts();
        let old = now.saturating_sub(120);
        let mut loaded = std::collections::HashMap::new();
        loaded.insert(
            "edge".to_string(),
            storage::Loaded { raw: vec![sample(old, 20)], m5: vec![], h1: vec![] },
        );
        let store = store::Store::new(&specs, None, loaded, None);
        {
            let mut st = store.lock().unwrap();
            st.set_error("other", "tcp: lookup failed".into());
            st.push("other", sample(now, 0));
        }
        let app = Arc::new(api::App { cfg, store, alerts: Default::default() });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(api::serve(listener, app));
        let (status, body) = http_get_raw(addr, "/api/targets").await;
        assert_eq!(status, 200);
        let json: Value = serde_json::from_str(&body).unwrap();
        let edge = json["targets"].as_array().unwrap().iter().find(|t| t["name"] == "edge").unwrap();
        assert_eq!(edge["stale"], true);
        assert_eq!(edge["last_complete"], 0);
        assert_eq!(edge["interval_s"], 10.0);
        assert_eq!(edge["timeout_s"], 1.0);
        let other = json["targets"].as_array().unwrap().iter().find(|t| t["name"] == "other").unwrap();
        assert_eq!(other["error"], "tcp: lookup failed");
        assert_eq!(other["stale"], false);
        assert!(other["last_complete"].as_u64().unwrap() > 0);

        let (status, body) = http_get_raw(addr, "/api/series?batch=1&bucket=raw&name=edge&name=missing").await;
        assert_eq!(status, 200);
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["series"]["edge"]["points"][0][0], old);
        assert_eq!(json["series"]["missing"]["error"], "unknown target");
        let (status, _) = http_get_raw(addr, "/api/series?batch=1&bucket=bad&name=edge").await;
        assert_eq!(status, 400);
        task.abort();
    });
}

#[test]
fn alert_state_tracks_without_webhook() {
    run(async {
        let cfg = config(&format!(
            "[alert]\nloss_pct = 50\nfor_cycles = 1\nrecover_cycles = 1\n{TARGET}"
        ));
        let handle = alerts::start(&cfg.specs().unwrap(), &cfg, Arc::new(vec![]))
            .unwrap()
            .unwrap();
        handle.tx.send(("edge".into(), sample(100, 0))).unwrap();
        wait_for(|| {
            handle
                .status
                .lock()
                .unwrap()
                .get("edge")
                .map(|s| s.firing)
                .unwrap_or(false)
        })
        .await;
        handle.tx.send(("edge".into(), sample(120, 20))).unwrap();
        wait_for(|| !handle.status.lock().unwrap().contains_key("edge")).await;
    });
}

#[test]
fn alert_webhook_retries_with_stable_event_id() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut events = Vec::new();
            for attempt in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                events.push(read_event(&mut stream).await);
                let status = if attempt < 2 { "500 Internal Server Error" } else { "204 No Content" };
                stream
                    .write_all(format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n").as_bytes())
                    .await
                    .unwrap();
            }
            events
        });
        let cfg = config(&format!(
            "[alert]\nwebhook = \"http://{addr}/hook\"\nloss_pct = 50\nfor_cycles = 1\n{TARGET}"
        ));
        let handle = alerts::start(&cfg.specs().unwrap(), &cfg, Arc::new(vec![]))
            .unwrap()
            .unwrap();
        handle.tx.send(("edge".into(), sample(200, 0))).unwrap();
        let events = tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["id"], events[1]["id"]);
        assert_eq!(events[0]["id"], events[2]["id"]);
        assert!(events[2]["id"].as_str().unwrap().contains("edge"));
        assert_eq!(events[2]["event"], "firing");
        wait_for(|| handle.delivery.lock().unwrap().last_ok_at > 0).await;
        let d = handle.delivery.lock().unwrap();
        assert_eq!(d.attempts, 3);
        assert_eq!(d.failures, 2);
        assert!(d.last_error.is_none());
    });
}

#[test]
fn slow_webhook_does_not_block_other_targets() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel::<&'static str>();
        let server = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            let first_tx = done_tx.clone();
            tokio::spawn(async move {
                let _ = read_event(&mut first).await;
                tokio::time::sleep(Duration::from_millis(1200)).await;
                let _ = first
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await;
                let _ = first_tx.send("first");
            });
            let (mut second, _) = listener.accept().await.unwrap();
            let _ = read_event(&mut second).await;
            second
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            let _ = done_tx.send("second");
        });
        let cfg = config(&format!(
            r#"
[alert]
webhook = "http://{addr}/hook"
loss_pct = 50
for_cycles = 1
timeout = "3s"
[[target]]
name = "a"
address = "192.0.2.1"
probe = "icmp"
[[target]]
name = "b"
address = "192.0.2.2"
probe = "icmp"
"#
        ));
        let handle = alerts::start(&cfg.specs().unwrap(), &cfg, Arc::new(vec![]))
            .unwrap()
            .unwrap();
        handle.tx.send(("a".into(), sample(100, 0))).unwrap();
        handle.tx.send(("b".into(), sample(100, 0))).unwrap();
        let which = tokio::time::timeout(Duration::from_millis(800), done_rx.recv())
            .await
            .expect("second target's webhook was blocked by the first")
            .unwrap();
        assert_eq!(which, "second");
        server.abort();
    });
}

#[test]
fn http_probe_keeps_fixed_cycle_schedule() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                match listener.accept().await {
                    Ok((s, _)) => held.push(s),
                    Err(_) => break,
                }
            }
        });
        let cfg = config(&format!(
            r#"
[[target]]
name = "edge"
address = "http://{addr}/"
probe = "http"
interval = "2s"
count = 4
timeout = "400ms"
"#
        ));
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        let task = tokio::spawn(probe::http::run(specs[0].clone(), store.clone(), Arc::new(vec![])));
        tokio::time::sleep(Duration::from_millis(2800)).await;
        let st = store.lock().unwrap();
        let raw = &st.get("edge").unwrap().raw;
        assert!(!raw.is_empty(), "cycle should finish on the 2s schedule");
        assert_eq!(raw.back().unwrap().sent, 4);
        server.abort();
        task.abort();
    });
}

#[test]
fn icmp_setup_failure_is_recorded_and_retried() {
    let cfg = config(
        r#"
[[target]]
name = "edge"
address = "127.0.0.1"
probe = "icmp"
[target.egress]
device = "pinggrid-no-such-device"
"#,
    );
    let specs = cfg.specs().unwrap();
    let handle = store::Store::new(&specs, None, Default::default(), None);
    probe::spawn_all(specs, handle.clone(), Arc::new(vec![]));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(err) = handle.lock().unwrap().health("edge").and_then(|h| h.last_error.clone()) {
            assert!(err.contains("socket") || err.contains("egress"), "unexpected error: {err}");
            break;
        }
        assert!(Instant::now() < deadline, "icmp init error was not recorded");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn sigterm_flushes_pending_storage() {
    let bin = option_env!("CARGO_BIN_EXE_pinggrid")
        .expect("cargo should provide the pinggrid test binary path");
    let base = std::env::temp_dir().join(format!(
        "pinggrid-sigterm-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let sink = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let sink_addr = sink.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in sink.incoming() {
            if let Ok(s) = s {
                held.push(s);
            }
        }
    });
    let data = base.join("data");
    let cfg_path = base.join("config.toml");
    std::fs::write(
        &cfg_path,
        format!(
            r#"
listen = "127.0.0.1:0"
[storage]
dir = "{}"
flush_interval = "1h"
fsync = false

[[target]]
name = "edge"
address = "{}"
probe = "tcp"
interval = "300ms"
count = 1
timeout = "100ms"
"#,
            data.display(),
            sink_addr
        ),
    )
    .unwrap();
    let mut child = std::process::Command::new(bin)
        .arg(&cfg_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(900));
    let raw_files = || -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&data) {
            for e in rd.flatten() {
                if let Ok(rd2) = std::fs::read_dir(e.path().join("raw")) {
                    out.extend(rd2.flatten().map(|x| x.path()).filter(|p| p.extension().map(|v| v == "bin").unwrap_or(false)));
                }
            }
        }
        out
    };
    assert!(raw_files().is_empty(), "flush_interval=1h should keep data pending");
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "daemon exited with {status}");
            break;
        }
        assert!(Instant::now() < deadline, "daemon did not exit on SIGTERM");
        std::thread::sleep(Duration::from_millis(30));
    }
    let files = raw_files();
    assert!(!files.is_empty(), "SIGTERM should flush pending raw samples");
    let total: u64 = files.iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();
    assert!(total >= 20, "expected at least one 20-byte sample, got {total}");
    let _ = std::fs::remove_dir_all(&base);
}


#[test]
fn tcp_probe_records_resolution_error() {
    run(async {
        let cfg = config(
            r#"
[[target]]
name = "edge"
address = "127.0.0.1:notaport"
probe = "tcp"
interval = "5s"
count = 1
timeout = "200ms"
"#,
        );
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        let task = tokio::spawn(probe::tcp::run(specs[0].clone(), store.clone(), Arc::new(vec![])));
        wait_for(|| store.lock().unwrap().health("edge").and_then(|h| h.last_error.clone()).is_some()).await;
        let err = store.lock().unwrap().health("edge").unwrap().last_error.clone().unwrap();
        assert!(err.contains("lookup") || err.contains("port"), "unexpected error: {err}");
        assert_eq!(store.lock().unwrap().get("edge").unwrap().raw.back().unwrap().recv, 0);
        task.abort();
    });
}


#[test]
fn http_probe_supports_head_headers_and_user_agent() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server = tokio::spawn({
            let seen = seen.clone();
            async move {
                loop {
                    let Ok((mut s, _)) = listener.accept().await else { break };
                    let seen = seen.clone();
                    tokio::spawn(async move {
                        let req = read_request_head(&mut s).await;
                        seen.lock().unwrap().push(req);
                        let _ = s
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .await;
                    });
                }
            }
        });
        let cfg = config(&format!(
            r#"
[[target]]
name = "edge"
address = "http://{addr}/check"
probe = "http"
interval = "400ms"
count = 1
timeout = "500ms"
method = "head"
expect_status = "204"
user_agent = "probe-test/1"
[target.headers]
X-Test = "yes"
"#
        ));
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        let task = tokio::spawn(probe::http::run(specs[0].clone(), store.clone(), Arc::new(vec![])));
        wait_for(|| !store.lock().unwrap().get("edge").unwrap().raw.is_empty()).await;
        assert_eq!(store.lock().unwrap().get("edge").unwrap().raw.back().unwrap().recv, 1);
        let reqs = seen.lock().unwrap().clone();
        assert!(!reqs.is_empty());
        let req = &reqs[0];
        assert!(req.starts_with("HEAD /check HTTP/1.1\r\n"), "request was {req:?}");
        assert!(req.contains("\r\nUser-Agent: probe-test/1\r\n"));
        assert!(req.contains("\r\nX-Test: yes\r\n"));
        task.abort();
        server.abort();
    });
}

#[test]
fn http_probe_expect_status_filters_responses() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                tokio::spawn(async move {
                    let _ = read_request_head(&mut s).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        let cfg = config(&format!(
            r#"
[[target]]
name = "strict"
address = "http://{addr}/"
probe = "http"
interval = "400ms"
count = 1
timeout = "500ms"
expect_status = "200-299"
[[target]]
name = "loose"
address = "http://{addr}/"
probe = "http"
interval = "400ms"
count = 1
timeout = "500ms"
"#
        ));
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        for s in &specs {
            tokio::spawn(probe::http::run(s.clone(), store.clone(), Arc::new(vec![])));
        }
        wait_for(|| {
            let st = store.lock().unwrap();
            ["strict", "loose"]
                .iter()
                .all(|n| !st.get(n).unwrap().raw.is_empty())
        })
        .await;
        let st = store.lock().unwrap();
        assert_eq!(st.get("strict").unwrap().raw.back().unwrap().recv, 0);
        assert_eq!(st.get("loose").unwrap().raw.back().unwrap().recv, 1);
        server.abort();
    });
}

#[test]
fn http_probe_follows_redirects_and_drops_headers_cross_origin() {
    run(async {
        let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();
        let seen_a = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_b = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let server_b = tokio::spawn({
            let seen_b = seen_b.clone();
            async move {
                loop {
                    let Ok((mut s, _)) = listener_b.accept().await else { break };
                    let seen_b = seen_b.clone();
                    tokio::spawn(async move {
                        let req = read_request_head(&mut s).await;
                        seen_b.lock().unwrap().push(req);
                        let _ = s
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    });
                }
            }
        });
        let server_a = tokio::spawn({
            let seen_a = seen_a.clone();
            async move {
                loop {
                    let Ok((mut s, _)) = listener_a.accept().await else { break };
                    let seen_a = seen_a.clone();
                    tokio::spawn(async move {
                        let req = read_request_head(&mut s).await;
                        let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                        seen_a.lock().unwrap().push(req);
                        let resp = if path == "/start" {
                            "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                        } else if path == "/cross" {
                            format!("HTTP/1.1 302 Found\r\nLocation: http://{addr_b}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        } else {
                            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                        };
                        let _ = s.write_all(resp.as_bytes()).await;
                    });
                }
            }
        });
        let cfg = config(&format!(
            r#"
[[target]]
name = "same"
address = "http://{addr_a}/start"
probe = "http"
interval = "400ms"
count = 1
timeout = "1s"
follow_redirects = true
expect_status = "200-299"
user_agent = "probe-redirect/1"
[target.headers]
X-Test = "yes"
[[target]]
name = "cross"
address = "http://{addr_a}/cross"
probe = "http"
interval = "400ms"
count = 1
timeout = "1s"
follow_redirects = true
expect_status = "200-299"
user_agent = "probe-redirect/1"
[target.headers]
X-Test = "yes"
"#
        ));
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        for s in &specs {
            tokio::spawn(probe::http::run(s.clone(), store.clone(), Arc::new(vec![])));
        }
        wait_for(|| {
            let st = store.lock().unwrap();
            ["same", "cross"]
                .iter()
                .all(|n| !st.get(n).unwrap().raw.is_empty())
        })
        .await;
        let st = store.lock().unwrap();
        assert_eq!(st.get("same").unwrap().raw.back().unwrap().recv, 1);
        assert_eq!(st.get("cross").unwrap().raw.back().unwrap().recv, 1);
        let a = seen_a.lock().unwrap().clone();
        let final_a = a.iter().find(|r| r.starts_with("GET /final ")).expect("same-origin final request");
        assert!(final_a.contains("\r\nX-Test: yes\r\n"));
        let b = seen_b.lock().unwrap().clone();
        assert_eq!(b.len(), 1);
        assert!(!b[0].contains("X-Test:"));
        assert!(b[0].contains("\r\nUser-Agent: probe-redirect/1\r\n"));
        server_a.abort();
        server_b.abort();
    });
}

#[test]
fn http_probe_rejects_redirect_loop() {
    run(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let server = tokio::spawn({
            let hits = hits.clone();
            async move {
                loop {
                    let Ok((mut s, _)) = listener.accept().await else { break };
                    let hits = hits.clone();
                    tokio::spawn(async move {
                        let _ = read_request_head(&mut s).await;
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let _ = s
                            .write_all(b"HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    });
                }
            }
        });
        let cfg = config(&format!(
            r#"
[[target]]
name = "edge"
address = "http://{addr}/loop"
probe = "http"
interval = "400ms"
count = 1
timeout = "1s"
follow_redirects = true
expect_status = "200-299"
"#
        ));
        let specs = cfg.specs().unwrap();
        let store = store::Store::new(&specs, None, Default::default(), None);
        let task = tokio::spawn(probe::http::run(specs[0].clone(), store.clone(), Arc::new(vec![])));
        wait_for(|| !store.lock().unwrap().get("edge").unwrap().raw.is_empty()).await;
        assert_eq!(store.lock().unwrap().get("edge").unwrap().raw.back().unwrap().recv, 0);
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 4);
        task.abort();
        server.abort();
    });
}

#[test]
fn api_status_reports_target_storage_and_delivery() {
    run(async {
        let cfg = config(
            r#"
[probe]
interval = "10s"
timeout = "1s"
[[target]]
name = "edge"
group = "WAN"
address = "192.0.2.1"
probe = "icmp"
[target.egress]
device = "eth1"
dscp = 4
"#,
        );
        let specs = cfg.specs().unwrap();
        let now = probe::cycle_ts();
        let old = now.saturating_sub(120);
        let mut loaded = std::collections::HashMap::new();
        loaded.insert(
            "edge".to_string(),
            storage::Loaded { raw: vec![sample(old, 20)], m5: vec![], h1: vec![] },
        );
        let store = store::Store::new(&specs, None, loaded, None);
        {
            let mut st = store.lock().unwrap();
            st.set_resolved("edge", "192.0.2.1".parse().unwrap());
            st.set_alert_delivery(Arc::new(std::sync::Mutex::new(alerts::DeliveryStats {
                enabled: true,
                last_ok_at: now - 5,
                last_error: Some("boom".into()),
                last_error_at: now - 10,
                attempts: 3,
                failures: 1,
            })));
        }
        let app = Arc::new(api::App { cfg, store, alerts: Default::default() });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(api::serve(listener, app));
        let (status, body) = http_get_raw(addr, "/api/status").await;
        assert_eq!(status, 200);
        let json: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(json["targets"]["total"], 1);
        assert_eq!(json["targets"]["stale"], 1);
        let item = &json["targets"]["items"][0];
        assert_eq!(item["name"], "edge");
        assert_eq!(item["state"], "stale");
        assert_eq!(item["resolved_ip"], "192.0.2.1");
        assert_eq!(item["egress"]["device"], "eth1");
        assert_eq!(item["egress"]["dscp"], 4);
        assert_eq!(json["storage"]["enabled"], false);
        assert_eq!(json["alerts"]["webhook_configured"], false);
        assert_eq!(json["alerts"]["enabled"], true);
        assert_eq!(json["alerts"]["attempts"], 3);
        assert_eq!(json["alerts"]["failures"], 1);
        assert_eq!(json["alerts"]["last_error"], "boom");
        task.abort();
    });
}
