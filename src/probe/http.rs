use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use super::{cycle_ts, finish};
use crate::config::{Egress, HttpMethod, TargetSpec};
use crate::egress;
use crate::log::dlog;
use crate::store::{Sample, StoreHandle};
use crate::tls;

const MAX_REDIRECTS: u32 = 3;
const MAX_HEADER_BYTES: usize = 8192;

pub async fn run(spec: TargetSpec, store: StoreHandle, ca: Arc<Vec<u8>>) {
    let mut cycle_start = Instant::now();
    loop {
        let now = Instant::now();
        if cycle_start > now {
            tokio::time::sleep(cycle_start - now).await;
        }
        let ts = cycle_ts();
        let (sample, err, resolved) = measure(&spec, &ca, cycle_start, ts).await;
        {
            let mut st = store.lock().unwrap();
            if let Some(ip) = resolved {
                st.set_resolved(&spec.name, ip);
            }
            match err {
                Some(e) => st.set_error(&spec.name, e),
                None => st.clear_error(&spec.name),
            }
            st.push(&spec.name, sample);
        }
        cycle_start += spec.interval;
        let now = Instant::now();
        if cycle_start < now {
            cycle_start = now;
        }
    }
}

#[derive(Clone)]
struct Parsed {
    tls: bool,
    hostport: String,
    host: String,
    host_header: String,
    path: String,
}

struct HttpHead {
    status: u16,
    location: Option<String>,
}

fn parse_address(addr: &str) -> Parsed {
    let addr = addr.split('#').next().unwrap_or(addr);
    let (tls, rest) = if let Some(r) = addr.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = addr.strip_prefix("http://") {
        (false, r)
    } else {
        (false, addr)
    };
    let (hp, path) = match rest.find(|c| c == '/' || c == '?') {
        Some(i) if rest.as_bytes()[i] == b'?' => (&rest[..i], format!("/{}", &rest[i..])),
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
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
                path,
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
                path,
            }
        }
        None => {
            let hostport = format!("{hp}:{default_port}");
            Parsed {
                tls,
                hostport,
                host: hp.to_string(),
                host_header: hp.to_string(),
                path,
            }
        }
    }
}

fn port_of(p: &Parsed) -> Result<u16, String> {
    let (_, port) = p
        .hostport
        .rsplit_once(':')
        .ok_or_else(|| format!("bad host:port {}", p.hostport))?;
    port.parse::<u16>()
        .map_err(|_| format!("bad port {port:?} in {}", p.hostport))
}

fn same_origin(a: &Parsed, b: &Parsed) -> bool {
    if a.tls != b.tls || !a.host.eq_ignore_ascii_case(&b.host) {
        return false;
    }
    matches!((port_of(a), port_of(b)), (Ok(x), Ok(y)) if x == y)
}

fn resolve_location(base: &Parsed, location: &str) -> Result<Parsed, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("empty redirect Location".into());
    }
    if loc.len() > 2048 || loc.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("bad redirect Location {loc:?}"));
    }
    let loc = loc.split('#').next().unwrap_or("");
    if loc.is_empty() {
        return Err("empty redirect Location".into());
    }
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(parse_address(loc));
    }
    let scheme = if base.tls { "https://" } else { "http://" };
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(parse_address(&format!("{scheme}{rest}")));
    }
    let path = if loc.starts_with('/') {
        loc.to_string()
    } else if loc.starts_with('?') {
        let p = base.path.split('?').next().unwrap_or("/");
        format!("{p}{loc}")
    } else {
        let base_path = base.path.split('?').next().unwrap_or("/");
        let dir = match base_path.rfind('/') {
            Some(i) => &base_path[..=i],
            None => "/",
        };
        format!("{dir}{loc}")
    };
    Ok(Parsed {
        tls: base.tls,
        hostport: base.hostport.clone(),
        host: base.host.clone(),
        host_header: base.host_header.clone(),
        path,
    })
}

async fn resolve_host(
    spec: &TargetSpec,
    host: &str,
    port: u16,
    initial_host: &str,
    ca: &Arc<Vec<u8>>,
    deadline: Instant,
) -> Result<SocketAddr, String> {
    if let Some(ip) = spec.ip {
        if host.eq_ignore_ascii_case(initial_host) {
            return Ok(SocketAddr::new(ip, port));
        }
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!("timeout resolving {host}"));
    }
    if let Some(doh) = &spec.doh {
        let (url, host_s, egress, ca2) = (doh.clone(), host.to_string(), spec.egress.clone(), ca.clone());
        let task = tokio::task::spawn_blocking(move || crate::doh::resolve_a(&url, &host_s, &egress, remaining, &ca2));
        return match tokio::time::timeout(remaining, task).await {
            Ok(Ok(Ok(ip))) => Ok(SocketAddr::new(ip, port)),
            Ok(Ok(Err(e))) => {
                dlog!("http: doh {doh}: {e}");
                Err(format!("doh {doh}: {e}"))
            }
            Ok(Err(e)) => Err(format!("doh join: {e}")),
            Err(_) => Err(format!("doh {doh}: timeout")),
        };
    }
    let hostport = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    match tokio::time::timeout(remaining, tokio::net::lookup_host(hostport)).await {
        Ok(Ok(addrs)) => pick_addr(addrs).ok_or_else(|| format!("no address for {host}")),
        Ok(Err(e)) => {
            dlog!("http: lookup {host}: {e}");
            Err(format!("lookup {host}: {e}"))
        }
        Err(_) => Err(format!("lookup {host}: timeout")),
    }
}

async fn resolve_dest(spec: &TargetSpec, p: &Parsed, ca: &Arc<Vec<u8>>) -> Result<SocketAddr, String> {
    let port = port_of(p)?;
    let deadline = Instant::now() + spec.timeout;
    resolve_host(spec, &p.host, port, &p.host, ca, deadline)
        .await
        .map_err(|e| format!("http {}: {e}", spec.name))
}

fn build_request(p: &Parsed, method: HttpMethod, ua: &str, headers: &[(String, String)]) -> String {
    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\n",
        method.as_str(),
        p.path,
        p.host_header,
        ua
    );
    for (name, value) in headers {
        req.push_str(name);
        req.push_str(": ");
        req.push_str(value);
        req.push_str("\r\n");
    }
    req.push_str("Connection: close\r\n\r\n");
    req
}

fn header_value(head: &str, name: &str) -> Option<String> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
        Some(i)
    } else {
        data.windows(2).position(|w| w == b"\n\n")
    }
}

fn read_head(
    mut read: impl FnMut(&mut [u8]) -> std::io::Result<usize>,
    need_location: bool,
) -> Result<HttpHead, String> {
    let mut data = Vec::new();
    let mut buf = [0u8; 512];
    let mut status: Option<u16> = None;
    loop {
        let n = read(&mut buf).map_err(|e| format!("read {e}"))?;
        if n == 0 {
            return Err("connection closed before response".into());
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() > MAX_HEADER_BYTES {
            return Err("response headers too large".into());
        }
        if status.is_none() {
            if let Some(pos) = data.iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&data[..pos]);
                let line = line.trim_end_matches('\r');
                let mut parts = line.split_whitespace();
                let proto = parts.next().unwrap_or("");
                let code_s = parts.next().unwrap_or("");
                if !proto.starts_with("HTTP/") {
                    return Err(format!("bad status line {line:?}"));
                }
                let code: u16 = code_s
                    .parse()
                    .map_err(|_| format!("bad status code {code_s:?}"))?;
                if !(100..=599).contains(&code) {
                    return Err(format!("bad status code {code}"));
                }
                status = Some(code);
                if !need_location || !matches!(code, 301 | 302 | 303 | 307 | 308) {
                    return Ok(HttpHead { status: code, location: None });
                }
            }
        }
        if let Some(code) = status {
            if let Some(end) = find_header_end(&data) {
                let head = String::from_utf8_lossy(&data[..end]);
                return Ok(HttpHead {
                    status: code,
                    location: header_value(&head, "location"),
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn hop_blocking(
    p: &Parsed,
    dest: SocketAddr,
    method: HttpMethod,
    ua: &str,
    headers: &[(String, String)],
    egress: &Egress,
    timeout: Duration,
    ca: &[u8],
    insecure: bool,
    need_location: bool,
) -> Result<HttpHead, String> {
    let req = build_request(p, method, ua, headers);
    if p.tls {
        let stream = tls::connect(dest, &p.host, egress, timeout, ca, insecure)?;
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("write {e}"))?;
        read_head(|buf| stream.read(buf), need_location)
    } else {
        let domain = if dest.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
        let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))
            .map_err(|e| format!("socket {e}"))?;
        egress::apply(&sock, egress).map_err(|e| format!("egress {e}"))?;
        sock.connect_timeout(&SockAddr::from(dest), timeout)
            .map_err(|e| format!("connect {dest}: {e}"))?;
        sock.set_read_timeout(Some(timeout))
            .map_err(|e| format!("set_read_timeout {e}"))?;
        sock.set_write_timeout(Some(timeout))
            .map_err(|e| format!("set_write_timeout {e}"))?;
        let mut tcp = std::net::TcpStream::from(sock);
        tcp.write_all(req.as_bytes())
            .map_err(|e| format!("write {e}"))?;
        read_head(|buf| tcp.read(buf), need_location)
    }
}

async fn run_probe(
    spec: &TargetSpec,
    p: &Parsed,
    initial_dest: SocketAddr,
    ca: &Arc<Vec<u8>>,
    timeout: Duration,
) -> Result<u16, String> {
    let deadline = Instant::now() + timeout;
    let mut current = p.clone();
    let mut dest = initial_dest;
    let mut method = spec.method;
    let mut hops = 0u32;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timeout".into());
        }
        let headers = if same_origin(p, &current) {
            spec.headers.clone()
        } else {
            Vec::new()
        };
        let p2 = current.clone();
        let ua = spec.user_agent.clone();
        let egress = spec.egress.clone();
        let ca2 = ca.clone();
        let insecure = spec.insecure;
        let need_location = spec.follow_redirects;
        let task = tokio::task::spawn_blocking(move || {
            hop_blocking(
                &p2,
                dest,
                method,
                &ua,
                &headers,
                &egress,
                remaining,
                &ca2,
                insecure,
                need_location,
            )
        });
        let head = match tokio::time::timeout(remaining, task).await {
            Err(_) => return Err("timeout".into()),
            Ok(Err(e)) => return Err(format!("probe task: {e}")),
            Ok(Ok(Err(e))) => return Err(e),
            Ok(Ok(Ok(h))) => h,
        };
        let redirect = matches!(head.status, 301 | 302 | 303 | 307 | 308);
        if spec.follow_redirects && redirect {
            if let Some(loc) = head.location.as_deref() {
                if hops >= MAX_REDIRECTS {
                    return Err(format!("too many redirects (last {})", head.status));
                }
                let next = resolve_location(&current, loc)?;
                if head.status == 303 {
                    method = HttpMethod::Get;
                }
                let next_port = port_of(&next)?;
                let next_dest = resolve_host(spec, &next.host, next_port, &p.host, ca, deadline).await?;
                current = next;
                dest = next_dest;
                hops += 1;
                continue;
            }
        }
        if let Some(matcher) = &spec.expect_status {
            if !matcher.matches(head.status) {
                return Err(format!("status {} not accepted", head.status));
            }
        }
        return Ok(head.status);
    }
}

async fn measure(spec: &TargetSpec, ca: &Arc<Vec<u8>>, cycle_start: Instant, ts: u64) -> (Sample, Option<String>, Option<IpAddr>) {
    let p = parse_address(&spec.address);
    let initial_dest = match resolve_dest(spec, &p, ca).await {
        Ok(d) => d,
        Err(e) => {
            let (recv, min, max, median) = finish(&[]);
            return (Sample { ts, sent: spec.count, recv, min, max, median }, Some(e), None);
        }
    };
    let mut rtts = Vec::with_capacity(spec.count as usize);
    let mut attempted = 0u16;
    let spread = spec.spread();
    let cycle_end = cycle_start + spec.interval;
    for i in 0..spec.count {
        let slot = cycle_start + spread * i as u32;
        let now = Instant::now();
        if now >= slot + spread {
            continue;
        }
        if now < slot {
            tokio::time::sleep(slot - now).await;
        }
        let now = Instant::now();
        let remaining = cycle_end.saturating_duration_since(now);
        let timeout = spec.timeout.min(remaining);
        if timeout.is_zero() {
            break;
        }
        attempted += 1;
        let t0 = Instant::now();
        let ok = match run_probe(spec, &p, initial_dest, ca, timeout).await {
            Ok(_) => true,
            Err(e) => {
                dlog!("http {}: {e}", spec.name);
                false
            }
        };
        rtts.push(if ok {
            t0.elapsed().as_micros().min(u32::MAX as u128) as u32
        } else {
            0
        });
    }
    let (recv, min, max, median) = finish(&rtts);
    let sent = if attempted == 0 { spec.count } else { attempted };
    (Sample { ts, sent, recv, min, max, median }, None, Some(initial_dest.ip()))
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
