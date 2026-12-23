use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::tcp::connect_once;
use super::{cycle_ts, finish, pause};
use crate::config::{Egress, TargetSpec};
use crate::log::dlog;
use crate::store::{Sample, StoreHandle};
use crate::tls;

pub async fn run(spec: TargetSpec, store: StoreHandle, ca: Arc<Vec<u8>>) {
    loop {
        let started = Instant::now();
        let sample = measure(&spec, &ca).await;
        store.lock().unwrap().push(&spec.name, sample);
        pause(spec.interval, started).await;
    }
}

struct Parsed {
    tls: bool,
    hostport: String,
    host: String,
    host_header: String,
    path: String,
}

fn parse_address(addr: &str) -> Parsed {
    let (tls, rest) = if let Some(r) = addr.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = addr.strip_prefix("http://") {
        (false, r)
    } else {
        (false, addr)
    };
    let (hp, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let default_port = if tls { 443 } else { 80 };
    if let Some(rest) = hp.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
            let hostport = match port {
                Some(p) => format!("[{host}]:{p}"),
                None => format!("[{host}]:{default_port}"),
            };
            return Parsed {
                tls,
                hostport,
                host: host.to_string(),
                host_header: hp.to_string(),
                path: path.to_string(),
            };
        }
    }
    let port = hp.rsplit_once(':').and_then(|(_, p)| {
        if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
            Some(p)
        } else {
            None
        }
    });
    match port {
        Some(_) => {
            let host = hp.rsplit_once(':').map(|(h, _)| h).unwrap_or(hp);
            Parsed {
                tls,
                hostport: hp.to_string(),
                host: host.to_string(),
                host_header: hp.to_string(),
                path: path.to_string(),
            }
        }
        None => {
            let hostport = format!("{hp}:{default_port}");
            Parsed {
                tls,
                hostport,
                host: hp.to_string(),
                host_header: hp.to_string(),
                path: path.to_string(),
            }
        }
    }
}

async fn resolve_dest(spec: &TargetSpec, p: &Parsed, ca: &Arc<Vec<u8>>) -> Option<SocketAddr> {
    if let Some(ip) = spec.ip {
        let port: u16 = p.hostport.rsplit_once(':')?.1.parse().ok()?;
        return Some(SocketAddr::new(ip, port));
    }
    if let Some(doh) = &spec.doh {
        let port: u16 = p.hostport.rsplit_once(':')?.1.parse().ok()?;
        let (url, host, egress, timeout, ca) = (doh.clone(), p.host.clone(), spec.egress.clone(), spec.timeout, ca.clone());
        let url_q = url.clone();
        let res = tokio::task::spawn_blocking(move || crate::doh::resolve_a(&url_q, &host, &egress, timeout, &ca)).await;
        match res {
            Ok(Ok(ip)) => return Some(SocketAddr::new(ip, port)),
            Ok(Err(e)) => {
                dlog!("http {}: doh {url}: {e}", spec.name);
                return None;
            }
            Err(e) => {
                dlog!("http {}: doh join: {e}", spec.name);
                return None;
            }
        }
    }
    match tokio::net::lookup_host(&p.hostport).await {
        Ok(addrs) => pick_addr(addrs),
        Err(e) => {
            dlog!("http {}: lookup {}: {e}", spec.name, p.hostport);
            None
        }
    }
}

async fn measure(spec: &TargetSpec, ca: &Arc<Vec<u8>>) -> Sample {
    let ts = cycle_ts();
    let p = parse_address(&spec.address);
    let mut rtts = Vec::with_capacity(spec.count as usize);
    if let Some(dest) = resolve_dest(spec, &p, ca).await {
        for _ in 0..spec.count {
            let t0 = Instant::now();
            let ok = if p.tls {
                let (name, host, host_header, path) = (spec.name.clone(), p.host.clone(), p.host_header.clone(), p.path.clone());
                let (egress, timeout, ca, insecure) = (spec.egress.clone(), spec.timeout, ca.clone(), spec.insecure);
                tokio::time::timeout(
                    timeout,
                    tokio::task::spawn_blocking(move || {
                        https_once(&name, dest, &host, &host_header, &path, &egress, timeout, &ca, insecure)
                    }),
                )
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(false)
            } else {
                tokio::time::timeout(spec.timeout, async {
                    let stream = connect_once(dest, &spec.egress, spec.timeout).await?;
                    http_get(stream, &p.host_header, &p.path).await
                })
                .await
                .unwrap_or(None)
                .is_some()
            };
            rtts.push(if ok { t0.elapsed().as_micros().min(u32::MAX as u128) as u32 } else { 0 });
            tokio::time::sleep(spec.spread()).await;
        }
    }
    let (recv, min, max, median) = finish(&rtts);
    Sample { ts, sent: spec.count, recv, min, max, median }
}

fn pick_addr(addrs: impl Iterator<Item = SocketAddr>) -> Option<SocketAddr> {
    let mut first = None;
    for a in addrs {
        if first.is_none() {
            first = Some(a);
        }
        if a.is_ipv4() {
            return Some(a);
        }
    }
    first
}

async fn http_get(mut stream: tokio::net::TcpStream, host: &str, path: &str) -> Option<()> {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: pinggrid\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await.ok()?;
    let mut buf = [0u8; 512];
    let mut read = 0;
    while read < 12 {
        let n = stream.read(&mut buf[read..]).await.ok()?;
        if n == 0 {
            break;
        }
        read += n;
    }
    if read >= 12 && buf.starts_with(b"HTTP/") {
        Some(())
    } else {
        dlog!("http: short reply ({read} bytes)");
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn https_once(
    name: &str,
    dest: SocketAddr,
    host: &str,
    host_header: &str,
    path: &str,
    egress: &Egress,
    timeout: Duration,
    ca: &[u8],
    insecure: bool,
) -> bool {
    match try_https(dest, host, host_header, path, egress, timeout, ca, insecure) {
        Ok(()) => true,
        Err(e) => {
            dlog!("https {name}: {e}");
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn try_https(
    dest: SocketAddr,
    host: &str,
    host_header: &str,
    path: &str,
    egress: &Egress,
    timeout: Duration,
    ca: &[u8],
    insecure: bool,
) -> Result<(), String> {
    let tls = tls::connect(dest, host, egress, timeout, ca, insecure)?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: pinggrid\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(req.as_bytes()).map_err(|e| format!("write {e}"))?;
    let mut buf = [0u8; 512];
    let mut read = 0;
    while read < 12 {
        let n = tls.read(&mut buf[read..]).map_err(|e| format!("read {e}"))?;
        if n == 0 {
            break;
        }
        read += n;
    }
    if read >= 12 && buf.starts_with(b"HTTP/") {
        Ok(())
    } else {
        Err(format!("short reply ({read} bytes)"))
    }
}
