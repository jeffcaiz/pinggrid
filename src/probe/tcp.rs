use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tokio::net::TcpStream;

use super::{cycle_ts, finish};
use crate::config::{Egress, TargetSpec};
use crate::log::dlog;
use crate::egress;
use crate::store::{Sample, StoreHandle};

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

async fn measure(spec: &TargetSpec, ca: &Arc<Vec<u8>>, cycle_start: Instant, ts: u64) -> (Sample, Option<String>, Option<IpAddr>) {
    let dest = match resolve_dest(spec, ca).await {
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
        let ok = connect_once(dest, &spec.egress, timeout).await.is_some();
        rtts.push(if ok { t0.elapsed().as_micros().min(u32::MAX as u128) as u32 } else { 0 });
    }
    let (recv, min, max, median) = finish(&rtts);
    let sent = if attempted == 0 { spec.count } else { attempted };
    (Sample { ts, sent, recv, min, max, median }, None, Some(dest.ip()))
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

async fn resolve_dest(spec: &TargetSpec, ca: &Arc<Vec<u8>>) -> Result<SocketAddr, String> {
    if let Some(ip) = spec.ip {
        let Some((_, port)) = spec.address.rsplit_once(':') else {
            return Err(format!("tcp {}: address must be host:port", spec.name));
        };
        let port: u16 = port
            .parse()
            .map_err(|_| format!("tcp {}: bad port {port:?}", spec.name))?;
        return Ok(SocketAddr::new(ip, port));
    }
    if let Some(doh) = &spec.doh {
        let Some((host, port)) = spec.address.rsplit_once(':') else {
            return Err(format!("tcp {}: address must be host:port", spec.name));
        };
        let port: u16 = port
            .parse()
            .map_err(|_| format!("tcp {}: bad port {port:?}", spec.name))?;
        let (url, host, egress, timeout, ca) = (doh.clone(), host.to_string(), spec.egress.clone(), spec.timeout, ca.clone());
        let url_q = url.clone();
        let res = tokio::task::spawn_blocking(move || crate::doh::resolve_a(&url_q, &host, &egress, timeout, &ca)).await;
        match res {
            Ok(Ok(ip)) => return Ok(SocketAddr::new(ip, port)),
            Ok(Err(e)) => {
                dlog!("tcp {}: doh {url}: {e}", spec.name);
                return Err(format!("tcp {}: doh {url}: {e}", spec.name));
            }
            Err(e) => {
                dlog!("tcp {}: doh join: {e}", spec.name);
                return Err(format!("tcp {}: doh join: {e}", spec.name));
            }
        }
    }
    match tokio::net::lookup_host(&spec.address).await {
        Ok(addrs) => pick_addr(addrs)
            .ok_or_else(|| format!("tcp {}: no address for {}", spec.name, spec.address)),
        Err(e) => {
            dlog!("tcp {}: lookup {}: {e}", spec.name, spec.address);
            Err(format!("tcp {}: lookup {}: {e}", spec.name, spec.address))
        }
    }
}

pub async fn connect_once(dest: SocketAddr, e: &Egress, timeout: Duration) -> Option<TcpStream> {
    let domain = if dest.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };
    let sock = Socket::new(domain, Type::STREAM, Some(Protocol::TCP)).ok()?;
    if let Err(e) = egress::apply(&sock, e) {
        dlog!("tcp: egress {e}");
        return None;
    }
    if let Err(e) = sock.set_nonblocking(true) {
        dlog!("tcp: nonblock {e}");
        return None;
    }
    match sock.connect(&SockAddr::from(dest)) {
        Ok(()) => {}
        // Linux: EINPROGRESS (115) / EALREADY (114) are the expected outcomes of a
        // non-blocking connect that is still in flight.
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock || matches!(err.raw_os_error(), Some(115) | Some(114)) => {}
        Err(e) => { dlog!("tcp: connect {dest}: {e}"); return None; }
    }
    let stream = match TcpStream::from_std(std::net::TcpStream::from(sock)) {
        Ok(s) => s,
        Err(e) => { dlog!("tcp: from_std {e}"); return None; }
    };
    match tokio::time::timeout(timeout, async {
        let _ = stream.writable().await;
        stream.take_error()
    })
    .await
    {
        Ok(Ok(None)) => Some(stream),
        Ok(Ok(Some(e))) => { dlog!("tcp: {dest}: {e}"); None }
        Ok(Err(e)) => { dlog!("tcp: take_error {e}"); None }
        Err(_) => { dlog!("tcp: {dest}: timeout"); None }
    }
}
