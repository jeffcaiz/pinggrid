use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use crate::config::Egress;
use crate::tls;

static NEXT_ID: AtomicU16 = AtomicU16::new(1);

struct Url {
    host: String,
    host_header: String,
    path: String,
    port: u16,
}

fn parse_url(url: &str) -> Result<Url, String> {
    let rest = url.strip_prefix("https://").ok_or("doh url must start with https://")?;
    let (hp, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = if let Some(rest) = hp.strip_prefix('[') {
        if let Some((h, after)) = rest.split_once(']') {
            let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()).unwrap_or(443);
            (h.to_string(), port)
        } else {
            (hp.to_string(), 443)
        }
    } else {
        match hp.rsplit_once(':') {
            Some((h, p)) => match p.parse::<u16>() {
                Ok(port) => (h.to_string(), port),
                Err(_) => (hp.to_string(), 443),
            },
            None => (hp.to_string(), 443),
        }
    };
    if host.is_empty() {
        return Err("empty doh host".into());
    }
    Ok(Url { host, host_header: hp.to_string(), path: path.to_string(), port })
}

fn url_dest(u: &Url) -> Result<SocketAddr, String> {
    if let Ok(ip) = u.host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, u.port));
    }
    let addrs: Vec<SocketAddr> = (u.host.as_str(), u.port).to_socket_addrs().map_err(|e| format!("{}: {e}", u.host))?.collect();
    addrs.iter().find(|a| a.is_ipv4()).or_else(|| addrs.first()).copied().ok_or_else(|| format!("{}: no address", u.host))
}

pub fn resolve_a(url: &str, name: &str, egress: &Egress, timeout: Duration, ca: &[u8]) -> Result<IpAddr, String> {
    let u = parse_url(url)?;
    let dest = url_dest(&u)?;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let query = encode_query(id, name)?;
    let stream = tls::connect(dest, &u.host, egress, timeout, ca, false)?;
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: pinggrid\r\nContent-Type: application/dns-message\r\nAccept: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        u.path,
        u.host_header,
        query.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("write: {e}"))?;
    stream.write_all(&query).map_err(|e| format!("write: {e}"))?;

    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let mut read_err = None;
    loop {
        if buf.len() >= 16384 {
            break;
        }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(e) => {
                read_err = Some(e.to_string());
                break;
            }
        }
    }
    let split = find(&buf, b"\r\n\r\n").ok_or_else(|| match read_err {
        Some(e) => format!("bad response ({e})"),
        None => "bad response (no header end)".into(),
    })?;
    let head = String::from_utf8_lossy(&buf[..split]);
    let status = head.lines().next().unwrap_or("");
    let mut parts = status.split_whitespace();
    let proto = parts.next().unwrap_or("");
    let code = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") || code != "200" {
        return Err(format!("http status {status:?}"));
    }
    let body = &buf[split + 4..];
    let body = match content_length(&head)? {
        Some(n) => body.get(..n).ok_or("short body")?,
        None => body,
    };
    parse_a(body, id)
}

fn content_length(head: &str) -> Result<Option<usize>, String> {
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                return v.trim().parse::<usize>().map(Some).map_err(|_| "bad content-length".to_string());
            }
        }
    }
    Ok(None)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn encode_query(id: u16, name: &str) -> Result<Vec<u8>, String> {
    let name = name.trim_end_matches('.');
    if name.is_empty() {
        return Err("empty name".into());
    }
    let mut q = Vec::with_capacity(18 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // RD
    q.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    q.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // AN, NS, AR
    if name.len() > 253 {
        return Err(format!("name too long {name:?}"));
    }
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("bad name {name:?}"));
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&1u16.to_be_bytes()); // QTYPE A
    q.extend_from_slice(&1u16.to_be_bytes()); // QCLASS IN
    Ok(q)
}

fn parse_a(buf: &[u8], id: u16) -> Result<IpAddr, String> {
    if buf.len() < 12 {
        return Err("short dns response".into());
    }
    if u16::from_be_bytes([buf[0], buf[1]]) != id {
        return Err("dns id mismatch".into());
    }
    let rcode = u16::from_be_bytes([buf[2], buf[3]]) & 0x0f;
    if rcode != 0 {
        return Err(format!("dns rcode {rcode}"));
    }
    let qd = u16::from_be_bytes([buf[4], buf[5]]) as usize;
    let an = u16::from_be_bytes([buf[6], buf[7]]) as usize;
    let mut pos = 12;
    for _ in 0..qd {
        pos = skip_name(buf, pos)?;
        pos = pos.checked_add(4).ok_or("dns overflow")?;
        if pos > buf.len() {
            return Err("dns truncated".into());
        }
    }
    for _ in 0..an {
        pos = skip_name(buf, pos)?;
        if pos + 10 > buf.len() {
            return Err("dns truncated".into());
        }
        let rtype = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
        let rdlen = u16::from_be_bytes([buf[pos + 8], buf[pos + 9]]) as usize;
        pos += 10;
        if pos + rdlen > buf.len() {
            return Err("dns truncated".into());
        }
        if rtype == 1 && rdlen == 4 {
            return Ok(IpAddr::V4(Ipv4Addr::new(buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3])));
        }
        pos += rdlen;
    }
    Err("no A record".into())
}

fn skip_name(buf: &[u8], mut pos: usize) -> Result<usize, String> {
    for _ in 0..128 {
        if pos >= buf.len() {
            return Err("dns name truncated".into());
        }
        let b = buf[pos];
        if b == 0 {
            return Ok(pos + 1);
        }
        if b & 0xc0 == 0xc0 {
            if pos + 1 >= buf.len() {
                return Err("dns name truncated".into());
            }
            return Ok(pos + 2);
        }
        if b & 0xc0 != 0 {
            return Err("dns bad label".into());
        }
        pos += 1 + b as usize;
    }
    Err("dns name too long".into())
}
