use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use crate::config::{AlertRule, Config, Egress, ProbeKind, TargetSpec};
use crate::egress;
use crate::log::dlog;
use crate::store::Sample;
use crate::tls;

#[derive(Clone)]
struct Rule {
    name: String,
    group: String,
    address: String,
    probe: ProbeKind,
    alert: AlertRule,
}

struct State {
    bad: u32,
    good: u32,
    firing: bool,
    fired_at: u64,
}

struct Notifier {
    url: Url,
    timeout: Duration,
    egress: Egress,
    ca: Arc<Vec<u8>>,
}

struct Url {
    tls: bool,
    host: String,
    host_header: String,
    port: u16,
    path: String,
}

#[derive(Clone, Copy, Default)]
pub struct AlertStatus {
    pub firing: bool,
    pub since: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DeliveryStats {
    pub enabled: bool,
    pub last_ok_at: u64,
    pub last_error: Option<String>,
    pub last_error_at: u64,
    pub attempts: u64,
    pub failures: u64,
}

pub type DeliveryHealth = Arc<Mutex<DeliveryStats>>;

pub struct AlertHandle {
    pub tx: SyncSender<(String, Sample)>,
    pub status: Arc<Mutex<HashMap<String, AlertStatus>>>,
    pub delivery: DeliveryHealth,
}

struct AlertEvent {
    rule: Rule,
    body: String,
}

const SAMPLE_QUEUE: usize = 1024;
const DELIVERY_QUEUE_PER_TARGET: usize = 16;
const MAX_ATTEMPTS: u32 = 3;

pub fn start(specs: &[TargetSpec], cfg: &Config, ca: Arc<Vec<u8>>) -> Result<Option<AlertHandle>, String> {
    let mut rules: HashMap<String, Rule> = HashMap::new();
    for s in specs {
        if let Some(alert) = &s.alert {
            rules.insert(
                s.name.clone(),
                Rule {
                    name: s.name.clone(),
                    group: s.group.clone(),
                    address: s.address.clone(),
                    probe: s.probe,
                    alert: alert.clone(),
                },
            );
        }
    }
    if rules.is_empty() {
        return Ok(None);
    }
    let timeout = crate::config::parse_dur(cfg.alert.timeout.as_deref().unwrap_or("5s"))?;
    let notifier: Option<Arc<Notifier>> = match cfg.alert.webhook.as_deref() {
        Some(webhook) => Some(Arc::new(Notifier {
            url: parse_url(webhook)?,
            timeout,
            egress: cfg.alert.egress.clone().unwrap_or_default(),
            ca,
        })),
        None => {
            eprintln!(
                "pinggrid: alert thresholds set for {} target(s) but [alert] webhook is not set; webhook delivery disabled",
                rules.len()
            );
            None
        }
    };
    let (tx, rx) = mpsc::sync_channel::<(String, Sample)>(SAMPLE_QUEUE);
    let status: Arc<Mutex<HashMap<String, AlertStatus>>> = Arc::new(Mutex::new(HashMap::new()));
    let delivery: DeliveryHealth = Arc::new(Mutex::new(DeliveryStats {
        enabled: notifier.is_some(),
        ..Default::default()
    }));
    let status_thread = status.clone();
    let delivery_thread = delivery.clone();
    std::thread::Builder::new()
        .name("alerts".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let mut states: HashMap<String, State> = HashMap::new();
            let mut workers: HashMap<String, SyncSender<AlertEvent>> = HashMap::new();
            for (name, sample) in rx {
                let Some(rule) = rules.get(&name) else { continue };
                let st = states.entry(name).or_insert(State { bad: 0, good: 0, firing: false, fired_at: 0 });
                let sent = sample.sent.max(1);
                let got = sample.recv.min(sample.sent);
                let loss = 100.0 * (sent - got) as f64 / sent as f64;
                let median_ms = sample.median as f64 / 1000.0;
                // A median rule alone cannot judge a cycle with no replies at all.
                if rule.alert.median_ms.is_some() && rule.alert.loss_pct.is_none() && got == 0 {
                    continue;
                }
                let loss_hit = rule.alert.loss_pct.map(|t| loss >= t as f64).unwrap_or(false);
                let med_hit = rule.alert.median_ms.map(|t| got > 0 && median_ms >= t as f64).unwrap_or(false);
                let bad = loss_hit || med_hit;
                if bad {
                    st.good = 0;
                    if !st.firing {
                        st.bad += 1;
                        if st.bad >= rule.alert.for_cycles {
                            st.firing = true;
                            st.bad = 0;
                            st.fired_at = sample.ts;
                            status_thread.lock().unwrap().insert(
                                rule.name.clone(),
                                AlertStatus { firing: true, since: sample.ts },
                            );
                            let mut reasons = Vec::new();
                            if loss_hit {
                                reasons.push("loss_pct");
                            }
                            if med_hit {
                                reasons.push("median_ms");
                            }
                            let body = payload("firing", rule, &sample, loss, got, Some(reasons.join("+")), None);
                            if let Some(n) = &notifier {
                                let worker = workers
                                    .entry(rule.name.clone())
                                    .or_insert_with(|| spawn_delivery_worker(n.clone(), delivery_thread.clone()));
                                if worker.try_send(AlertEvent { rule: rule.clone(), body }).is_err() {
                                    eprintln!("pinggrid: alert delivery queue full for {}", rule.name);
                                }
                            }
                        }
                    }
                } else {
                    st.bad = 0;
                    if st.firing {
                        st.good += 1;
                        if st.good >= rule.alert.recover_cycles {
                            st.firing = false;
                            st.good = 0;
                            status_thread.lock().unwrap().remove(&rule.name);
                            let dur = sample.ts.saturating_sub(st.fired_at);
                            let body = payload("resolved", rule, &sample, loss, got, None, Some(dur));
                            if let Some(n) = &notifier {
                                let worker = workers
                                    .entry(rule.name.clone())
                                    .or_insert_with(|| spawn_delivery_worker(n.clone(), delivery_thread.clone()));
                                if worker.try_send(AlertEvent { rule: rule.clone(), body }).is_err() {
                                    eprintln!("pinggrid: alert delivery queue full for {}", rule.name);
                                }
                            }
                        }
                    }
                }
            }
        })
        .expect("spawn alert thread");
    Ok(Some(AlertHandle { tx, status, delivery }))
}

fn payload(
    event: &str,
    rule: &Rule,
    sample: &Sample,
    loss: f64,
    got: u16,
    reason: Option<String>,
    duration_s: Option<u64>,
) -> String {
    let round1 = |micros: u32| ((micros as f64 / 100.0).round()) / 10.0;
    let median_ms = if got > 0 { Some(round1(sample.median)) } else { None };
    let mut v = json!({
        "id": format!("{}-{}-{}", rule.name, event, sample.ts),
        "event": event,
        "target": rule.name,
        "group": rule.group,
        "address": rule.address,
        "probe": format!("{:?}", rule.probe).to_lowercase(),
        "time": sample.ts,
        "sent": sample.sent,
        "recv": sample.recv,
        "loss_pct": (loss * 100.0).round() / 100.0,
        "median_ms": median_ms,
        "min_ms": if got > 0 { Some(round1(sample.min)) } else { None },
        "max_ms": if got > 0 { Some(round1(sample.max)) } else { None },
        "thresholds": {
            "loss_pct": rule.alert.loss_pct,
            "median_ms": rule.alert.median_ms,
            "for_cycles": rule.alert.for_cycles,
            "recover_cycles": rule.alert.recover_cycles,
        },
    });
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    if let Some(d) = duration_s {
        v["duration_s"] = json!(d);
    }
    v.to_string()
}

fn spawn_delivery_worker(notifier: Arc<Notifier>, delivery: DeliveryHealth) -> SyncSender<AlertEvent> {
    let (tx, rx) = mpsc::sync_channel::<AlertEvent>(DELIVERY_QUEUE_PER_TARGET);
    std::thread::Builder::new()
        .name("alert-deliver".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            for ev in rx {
                deliver(&notifier, &ev, &delivery);
            }
        })
        .expect("spawn alert delivery thread");
    tx
}

fn deliver(notifier: &Notifier, ev: &AlertEvent, delivery: &DeliveryHealth) {
    let mut delay = Duration::from_millis(500);
    for attempt in 1..=MAX_ATTEMPTS {
        delivery.lock().unwrap().attempts += 1;
        match post(&notifier.url, &ev.body, &notifier.egress, notifier.timeout, &notifier.ca) {
            Ok(()) => {
                {
                    let mut d = delivery.lock().unwrap();
                    d.last_ok_at = now_s();
                    d.last_error = None;
                }
                if attempt > 1 {
                    dlog!("alert webhook sent for {} after {} attempts", ev.rule.name, attempt);
                } else {
                    dlog!("alert webhook sent for {}", ev.rule.name);
                }
                return;
            }
            Err(e) => {
                {
                    let mut d = delivery.lock().unwrap();
                    d.failures += 1;
                    d.last_error = Some(e.clone());
                    d.last_error_at = now_s();
                }
                if attempt == MAX_ATTEMPTS {
                    eprintln!(
                        "pinggrid: alert webhook for {} failed after {} attempts: {e}",
                        ev.rule.name, attempt
                    );
                } else {
                    eprintln!(
                        "pinggrid: alert webhook for {} attempt {} failed: {e}; retrying",
                        ev.rule.name, attempt
                    );
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn post(u: &Url, body: &str, egress: &Egress, timeout: Duration, ca: &[u8]) -> Result<(), String> {
    let dest = resolve_url_dest(u)?;
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: pinggrid\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        u.path,
        u.host_header,
        body.len(),
        body
    );
    if u.tls {
        let s = tls::connect(dest, &u.host, egress, timeout, ca, false)?;
        s.write_all(req.as_bytes()).map_err(|e| format!("write: {e}"))?;
        read_status(|buf| s.read(buf))
    } else {
        let domain = if dest.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
        let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)).map_err(|e| format!("socket {e}"))?;
        egress::apply(&sock, egress).map_err(|e| format!("egress {e}"))?;
        sock.connect_timeout(&SockAddr::from(dest), timeout)
            .map_err(|e| format!("connect {dest}: {e}"))?;
        sock.set_read_timeout(Some(timeout)).map_err(|e| format!("set_read_timeout {e}"))?;
        sock.set_write_timeout(Some(timeout)).map_err(|e| format!("set_write_timeout {e}"))?;
        let mut tcp = TcpStream::from(sock);
        tcp.write_all(req.as_bytes()).map_err(|e| format!("write: {e}"))?;
        read_status(|buf| tcp.read(buf))
    }
}

fn read_status(mut read: impl FnMut(&mut [u8]) -> std::io::Result<usize>) -> Result<(), String> {
    let mut buf = [0u8; 512];
    let mut n = 0;
    while n < 12 {
        let r = read(&mut buf[n..]).map_err(|e| format!("read: {e}"))?;
        if r == 0 {
            break;
        }
        n += r;
    }
    let text = String::from_utf8_lossy(&buf[..n]);
    let line = text.lines().next().unwrap_or("");
    let mut parts = line.split_whitespace();
    let proto = parts.next().unwrap_or("");
    let code = parts.next().unwrap_or("");
    if proto.starts_with("HTTP/1.") && code.starts_with('2') {
        Ok(())
    } else {
        Err(format!("webhook replied {line:?}"))
    }
}

fn parse_url(url: &str) -> Result<Url, String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("alert.webhook must start with http:// or https://".into());
    };
    let (hp, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some(rest) = hp.strip_prefix('[') {
        if let Some((h, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).unwrap_or(if tls { 443 } else { 80 });
            (h.to_string(), port)
        } else {
            (hp.to_string(), if tls { 443 } else { 80 })
        }
    } else {
        match hp.rsplit_once(':') {
            Some((h, p)) => match p.parse::<u16>() {
                Ok(port) => (h.to_string(), port),
                Err(_) => (hp.to_string(), if tls { 443 } else { 80 }),
            },
            None => (hp.to_string(), if tls { 443 } else { 80 }),
        }
    };
    if host.is_empty() {
        return Err("alert.webhook has empty host".into());
    }
    Ok(Url { tls, host, host_header: hp.to_string(), port, path: path.to_string() })
}

fn resolve_url_dest(u: &Url) -> Result<SocketAddr, String> {
    if let Ok(ip) = u.host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, u.port));
    }
    let addrs: Vec<SocketAddr> = (u.host.as_str(), u.port)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {}: {e}", u.host))?
        .collect();
    addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.first())
        .copied()
        .ok_or_else(|| format!("resolve {}: no address", u.host))
}
