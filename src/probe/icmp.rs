use std::collections::VecDeque;
use std::mem::MaybeUninit;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use super::{cycle_ts, finish};
use crate::config::{Egress, TargetSpec};
use crate::egress;
use crate::log::dlog;
use crate::store::{Sample, StoreHandle};

pub const MIN_GAP: Duration = Duration::from_millis(20);

#[derive(Default)]
struct RecvState {
    dest: Option<IpAddr>,
    in_flight: VecDeque<(u16, Instant)>,
    rtts: Vec<u32>,
}

type Shared = Arc<Mutex<RecvState>>;

struct TargetState {
    spec: TargetSpec,
    recv: Shared,
    sock: usize,
    v6: bool,
    cycle_ts: u64,
    cycle_start: Instant,
    gap: Duration,
    next_send: Instant,
    seq: u16,
    sent_total: u16,
}

pub fn run(specs: Vec<TargetSpec>, store: StoreHandle, ca: Arc<Vec<u8>>) {
    std::thread::Builder::new()
        .name("icmp-scheduler".into())
        .stack_size(128 * 1024)
        .spawn(move || scheduler(specs, store, ca))
        .expect("spawn icmp scheduler");
}

#[allow(clippy::needless_range_loop)]
fn scheduler(specs: Vec<TargetSpec>, store: StoreHandle, ca: Arc<Vec<u8>>) {
    let min_gap = specs.iter().map(|s| s.min_gap).max().unwrap_or(MIN_GAP).max(MIN_GAP);
    let mut sockets: Vec<(Egress, bool, Arc<Socket>)> = Vec::new();
    let mut targets: Vec<TargetState> = Vec::new();
    for spec in specs {
        let dest = if let Some(ip) = spec.ip {
            Some(ip)
        } else if let Some(doh) = &spec.doh {
            match crate::doh::resolve_a(doh, &spec.address, &spec.egress, spec.timeout, &ca) {
                Ok(ip) => Some(ip),
                Err(e) => {
                    dlog!("icmp {}: doh {doh}: {e}", spec.name);
                    None
                }
            }
        } else {
            resolve(&spec.address)
        };
        let Some(dest) = dest else {
            dlog!("icmp {}: cannot resolve {}", spec.name, spec.address);
            continue;
        };
        let v6 = dest.is_ipv6();
        let sock = match sockets.iter().position(|(e, v, _)| *e == spec.egress && *v == v6) {
            Some(i) => i,
            None => {
                let (domain, proto) = if v6 {
                    (Domain::IPV6, Protocol::ICMPV6)
                } else {
                    (Domain::IPV4, Protocol::ICMPV4)
                };
                let s = match Socket::new(domain, Type::RAW, Some(proto)) {
                    Ok(s) => s,
                    Err(e) => {
                        dlog!("icmp {}: socket: {e}", spec.name);
                        continue;
                    }
                };
                if let Err(e) = egress::apply(&s, &spec.egress) {
                    dlog!("icmp {}: egress: {e}", spec.name);
                    continue;
                }
                sockets.push((spec.egress.clone(), v6, Arc::new(s)));
                sockets.len() - 1
            }
        };
        let now = Instant::now();
        let interval = spec.interval;
        let cycle_ts = cycle_ts() / interval.as_secs() * interval.as_secs();
        let gap = interval / spec.count.max(1) as u32;
        targets.push(TargetState {
            spec,
            recv: Arc::new(Mutex::new(RecvState { dest: Some(dest), ..Default::default() })),
            sock,
            v6,
            cycle_ts,
            cycle_start: now,
            gap,
            next_send: now,
            seq: 0,
            sent_total: 0,
        });
    }
    if targets.is_empty() {
        return;
    }
    let states: Vec<Shared> = targets.iter().map(|t| t.recv.clone()).collect();
    for (_, v6, sock) in sockets.iter() {
        let states = states.clone();
        let sock = sock.clone();
        let v6 = *v6;
        std::thread::Builder::new()
            .name("icmp-recv".into())
            .stack_size(64 * 1024)
            .spawn(move || recv_loop(&sock, states, v6))
            .expect("spawn icmp recv thread");
    }
    let mut last_send: Option<Instant> = None;
    loop {
        let now = Instant::now();
        let mut pushed: Vec<(String, Sample)> = Vec::new();
        for t in targets.iter_mut() {
            let (in_flight, last_sent) = {
                let r = t.recv.lock().unwrap();
                (r.in_flight.len(), r.in_flight.back().map(|(_, at)| *at))
            };
            let cycle_end = t.cycle_start + t.spec.interval;
            let all_replied = t.sent_total >= t.spec.count && in_flight == 0;
            let expired = last_sent.map(|at| now >= at + t.spec.timeout).unwrap_or(false);
            if (t.sent_total >= t.spec.count && (all_replied || expired)) || now >= cycle_end + t.spec.timeout {
                let mut r = t.recv.lock().unwrap();
                let rtts = std::mem::take(&mut r.rtts);
                r.in_flight.clear();
                drop(r);
                let sent = t.sent_total;
                let (recv, min, max, median) = finish(&rtts);
                pushed.push((
                    t.spec.name.clone(),
                    Sample { ts: t.cycle_ts, sent, recv, min, max, median },
                ));
                // Advance to the cycle that follows the one just completed; if we
                // fell behind, skip whole intervals until the current one.
                t.cycle_start += t.spec.interval;
                t.cycle_ts += t.spec.interval.as_secs();
                while t.cycle_start + t.spec.interval <= now {
                    t.cycle_start += t.spec.interval;
                    t.cycle_ts += t.spec.interval.as_secs();
                }
                t.next_send = t.cycle_start;
                t.sent_total = 0;
            }
        }
        if !pushed.is_empty() {
            let mut st = store.lock().unwrap();
            for (name, s) in pushed {
                st.push(&name, s);
            }
        }
        for ti in 0..targets.len() {
            let t = &targets[ti];
            if t.sent_total >= t.spec.count || now < t.next_send {
                continue;
            }
            if let Some(last) = last_send {
                if now < last + min_gap {
                    break;
                }
            }
            let dest = match t.recv.lock().unwrap().dest {
                Some(d) => d,
                None => continue,
            };
            let seq = t.seq;
            let mut pkt = if t.v6 {
                // ICMPv6 echo request; the kernel computes the checksum for raw ICMPv6 sockets.
                vec![128u8, 0, 0, 0]
            } else {
                vec![8u8, 0, 0, 0]
            };
            pkt.extend((ti as u16).to_be_bytes());
            pkt.extend(seq.to_be_bytes());
            pkt.extend(std::iter::repeat_n(0x5a, 32));
            if !t.v6 {
                let c = checksum(&pkt);
                pkt[2..4].copy_from_slice(&c.to_be_bytes());
            }
            let sa = SockAddr::from(SocketAddr::new(dest, 0));
            let t = &mut targets[ti];
            let at = Instant::now();
            {
                let mut r = t.recv.lock().unwrap();
                r.in_flight.push_back((seq, at));
                if sockets[t.sock].2.send_to(&pkt, &sa).is_err() {
                    r.in_flight.pop_back();
                } else {
                    t.seq = t.seq.wrapping_add(1);
                    t.sent_total += 1;
                    last_send = Some(at);
                }
            }
            t.next_send = at + t.gap;
        }
        let next = targets
            .iter()
            .filter(|t| t.sent_total < t.spec.count)
            .map(|t| t.next_send)
            .min()
            .unwrap_or(now + Duration::from_millis(100));
        let wake = match last_send {
            Some(last) if next < last + min_gap => last + min_gap,
            _ => next,
        };
        if wake > now {
            std::thread::sleep((wake - now).min(Duration::from_millis(50)));
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn recv_loop(sock: &Socket, states: Vec<Shared>, v6: bool) {
    let mut buf = [MaybeUninit::<u8>::uninit(); 2048];
    loop {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(r) => r,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted) => continue,
            Err(e) => {
                dlog!("icmp recv: {e}");
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let src = from.as_socket().map(|a| a.ip());
        let b = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n) };
        let i = if v6 {
            // Raw ICMPv6 sockets deliver the ICMPv6 message without an IPv6 header.
            if b.len() < 8 || b[0] != 129 {
                continue;
            }
            b
        } else {
            if b.len() < 28 || (b[0] >> 4) != 4 {
                continue;
            }
            let ihl = ((b[0] & 0x0f) * 4) as usize;
            if ihl < 20 || ihl + 8 > b.len() {
                continue;
            }
            let i = &b[ihl..];
            if i[0] != 0 {
                continue;
            }
            i
        };
        let id = u16::from_be_bytes([i[4], i[5]]);
        let seq = u16::from_be_bytes([i[6], i[7]]);
        dlog!("icmp recv from {:?} type={} id={} seq={}", src, i[0], id, seq);
        let Some(r) = states.get(id as usize) else { continue };
        let mut r = r.lock().unwrap();
        if r.dest != src {
            continue;
        }
        if let Some(pos) = r.in_flight.iter().position(|(s, _)| *s == seq) {
            let (_, at) = r.in_flight.remove(pos).unwrap();
            let rtt = at.elapsed().as_micros().min(u32::MAX as u128) as u32;
            r.rtts.push(rtt);
        }
    }
}

fn resolve(host: &str) -> Option<IpAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(ip);
    }
    let addrs: Vec<IpAddr> = (host, 0).to_socket_addrs().ok()?.map(|a| a.ip()).collect();
    addrs.iter().find(|ip| ip.is_ipv4()).or_else(|| addrs.first()).copied()
}

fn checksum(b: &[u8]) -> u16 {
    let mut s: u32 = 0;
    for c in b.chunks(2) {
        s += (c[0] as u32) << 8 | if c.len() > 1 { c[1] as u32 } else { 0 };
    }
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}
