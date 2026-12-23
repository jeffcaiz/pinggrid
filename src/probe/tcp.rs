use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tokio::net::TcpStream;

use super::{cycle_ts, finish, pause};
use crate::config::{Egress, TargetSpec};
use crate::log::dlog;
use crate::egress;
use crate::store::{Sample, StoreHandle};

pub async fn run(spec: TargetSpec, store: StoreHandle, ca: Arc<Vec<u8>>) {
    loop {
        let started = Instant::now();
        let sample = measure(&spec, &ca).await;
        store.lock().unwrap().push(&spec.name, sample);
        pause(spec.interval, started).await;
    }
}

async fn measure(spec: &TargetSpec, ca: &Arc<Vec<u8>>) -> Sample {
    let ts = cycle_ts();
    let mut rtts = Vec::with_capacity(spec.count as usize);
    if let Some(dest) = resolve_dest(spec, ca).await {
        for _ in 0..spec.count {
            let t0 = Instant::now();
            let ok = connect_once(dest, &spec.egress, spec.timeout).await.is_some();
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

async fn resolve_dest(spec: &TargetSpec, ca: &Arc<Vec<u8>>) -> Option<SocketAddr> {
    if let Some(ip) = spec.ip {
        let (_, port) = spec.address.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        return Some(SocketAddr::new(ip, port));
    }
    if let Some(doh) = &spec.doh {
        let (host, port) = spec.address.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        let (url, host, egress, timeout, ca) = (doh.clone(), host.to_string(), spec.egress.clone(), spec.timeout, ca.clone());
        let url_q = url.clone();
        let res = tokio::task::spawn_blocking(move || crate::doh::resolve_a(&url_q, &host, &egress, timeout, &ca)).await;
        match res {
            Ok(Ok(ip)) => return Some(SocketAddr::new(ip, port)),
            Ok(Err(e)) => {
                dlog!("tcp {}: doh {url}: {e}", spec.name);
                return None;
            }
            Err(e) => {
                dlog!("tcp {}: doh join: {e}", spec.name);
                return None;
            }
        }
    }
    match tokio::net::lookup_host(&spec.address).await {
        Ok(addrs) => pick_addr(addrs),
        Err(e) => {
            dlog!("tcp {}: lookup {}: {e}", spec.name, spec.address);
            None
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
