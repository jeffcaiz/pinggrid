use std::collections::VecDeque;
use std::mem::MaybeUninit;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

use super::{cycle_ts, finish};
use crate::config::{Egress, TargetSpec};
use crate::egress;
use crate::log::dlog;
use crate::store::{Sample, StoreHandle};

pub const MIN_GAP: Duration = Duration::from_millis(20);
const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(60);
const DNS_REFRESH: Duration = Duration::from_secs(300);

#[derive(Default)]
struct RecvState {
    dest: Option<IpAddr>,
    in_flight: VecDeque<(u16, Instant)>,
    rtts: Vec<u32>,
}

type Shared = Arc<Mutex<RecvState>>;
type ResolveResult = (usize, Result<IpAddr, String>);

struct TargetState {
    spec: TargetSpec,
    slot: usize,
    recv: Shared,
    sock: usize,
    v6: bool,
    cycle_ts: u64,
    cycle_start: Instant,
    gap: Duration,
    next_send: Instant,
    seq: u16,
    sent_total: u16,
    next_refresh: Option<Instant>,
}

struct SlotState {
    spec: TargetSpec,
    active: Option<usize>,
    resolving: bool,
    next_attempt: Instant,
    retry: Duration,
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
    if specs.is_empty() || specs.len() > u16::MAX as usize {
        return;
    }
    let min_gap = specs.iter().map(|s| s.min_gap).max().unwrap_or(MIN_GAP).max(MIN_GAP);
    let mut sockets: Vec<(Egress, bool, Arc<Socket>)> = Vec::new();
    let mut active: Vec<TargetState> = Vec::new();
    let states: Arc<Mutex<Vec<Option<Shared>>>> = Arc::new(Mutex::new(vec![None; specs.len()]));
    let (rtx, rrx) = mpsc::channel::<ResolveResult>();
    let mut slots: Vec<SlotState> = specs
        .into_iter()
        .map(|spec| SlotState {
            spec,
            active: None,
            resolving: false,
            next_attempt: Instant::now(),
            retry: RETRY_MIN,
        })
        .collect();
    let mut last_send: Option<Instant> = None;
    loop {
        let now = Instant::now();
        loop {
            match rrx.try_recv() {
                Ok((slot_idx, res)) => {
                    if let Some(slot) = slots.get_mut(slot_idx) {
                        slot.resolving = false;
                        let name = slot.spec.name.clone();
                        let active_idx = slot.active;
                        match active_idx {
                            None => match res {
                                Ok(dest) => {
                                    let v6 = dest.is_ipv6();
                                    let egress = slot.spec.egress.clone();
                                    match ensure_socket(&mut sockets, &states, &egress, v6) {
                                        Ok(sock) => {
                                            let recv = Arc::new(Mutex::new(RecvState {
                                                dest: Some(dest),
                                                ..Default::default()
                                            }));
                                            states.lock().unwrap()[slot_idx] = Some(recv.clone());
                                            let interval = slot.spec.interval;
                                            let cycle_ts = cycle_ts() / interval.as_secs() * interval.as_secs();
                                            let gap = interval / slot.spec.count.max(1) as u32;
                                            let next_refresh = if needs_refresh(&slot.spec) {
                                                Some(now + DNS_REFRESH)
                                            } else {
                                                None
                                            };
                                            active.push(TargetState {
                                                spec: slot.spec.clone(),
                                                slot: slot_idx,
                                                recv,
                                                sock,
                                                v6,
                                                cycle_ts,
                                                cycle_start: now,
                                                gap,
                                                next_send: now,
                                                seq: 0,
                                                sent_total: 0,
                                                next_refresh,
                                            });
                                            slot.active = Some(active.len() - 1);
                                            slot.retry = RETRY_MIN;
                                            slot.next_attempt = now;
                                            {
                                                let mut st = store.lock().unwrap();
                                                st.clear_error(&name);
                                                st.set_resolved(&name, dest);
                                            }
                                            dlog!("icmp {name}: active on {dest}");
                                        }
                                        Err(e) => {
                                            store.lock().unwrap().set_error(&name, format!("icmp {name}: {e}"));
                                            schedule_retry(slot, now);
                                        }
                                    }
                                }
                                Err(e) => {
                                    dlog!("icmp {name}: {e}");
                                    store.lock().unwrap().set_error(&name, format!("icmp {name}: {e}"));
                                    schedule_retry(slot, now);
                                }
                            },
                            Some(ai) => match res {
                                Ok(dest) => {
                                    if let Some(t) = active.get_mut(ai) {
                                        let old = t.recv.lock().unwrap().dest;
                                        if old != Some(dest) {
                                            let v6 = dest.is_ipv6();
                                            let egress = t.spec.egress.clone();
                                            match ensure_socket(&mut sockets, &states, &egress, v6) {
                                                Ok(sock) => {
                                                    t.sock = sock;
                                                    t.v6 = v6;
                                                    {
                                                        let mut r = t.recv.lock().unwrap();
                                                        r.dest = Some(dest);
                                                        r.in_flight.clear();
                                                        r.rtts.clear();
                                                    }
                                                    {
                                                        let mut st = store.lock().unwrap();
                                                        st.clear_error(&name);
                                                        st.set_resolved(&name, dest);
                                                    }
                                                    dlog!("icmp {name}: refreshed ip {dest}");
                                                }
                                                Err(e) => {
                                                    store.lock().unwrap().set_error(&name, format!("icmp {name}: {e}"));
                                                }
                                            }
                                        } else {
                                            store.lock().unwrap().clear_error(&name);
                                        }
                                        t.next_refresh = if needs_refresh(&t.spec) {
                                            Some(now + DNS_REFRESH)
                                        } else {
                                            None
                                        };
                                    }
                                }
                                Err(e) => {
                                    dlog!("icmp {name}: refresh: {e}");
                                    store.lock().unwrap().set_error(&name, format!("icmp {name}: refresh: {e}"));
                                    if let Some(t) = active.get_mut(ai) {
                                        t.next_refresh = Some(now + RETRY_MAX);
                                    }
                                }
                            },
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        for slot_idx in 0..slots.len() {
            if slots[slot_idx].resolving {
                continue;
            }
            match slots[slot_idx].active {
                None => {
                    if now >= slots[slot_idx].next_attempt {
                        let spec = slots[slot_idx].spec.clone();
                        slots[slot_idx].resolving = true;
                        spawn_resolve(slot_idx, spec, &ca, &rtx);
                    }
                }
                Some(ai) => {
                    if let Some(t) = active.get(ai) {
                        if let Some(due) = t.next_refresh {
                            if now >= due {
                                let spec = slots[slot_idx].spec.clone();
                                active[ai].next_refresh = None;
                                slots[slot_idx].resolving = true;
                                spawn_resolve(slot_idx, spec, &ca, &rtx);
                            }
                        }
                    }
                }
            }
        }

        let now = Instant::now();
        let mut pushed: Vec<(String, Sample)> = Vec::new();
        for t in active.iter_mut() {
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
        let now = Instant::now();
        for ti in 0..active.len() {
            let t = &active[ti];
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
            pkt.extend((t.slot as u16).to_be_bytes());
            pkt.extend(seq.to_be_bytes());
            pkt.extend(std::iter::repeat_n(0x5a, 32));
            if !t.v6 {
                let c = checksum(&pkt);
                pkt[2..4].copy_from_slice(&c.to_be_bytes());
            }
            let sa = SockAddr::from(SocketAddr::new(dest, 0));
            let t = &mut active[ti];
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
        let next = active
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

fn schedule_retry(slot: &mut SlotState, now: Instant) {
    slot.next_attempt = now + slot.retry;
    slot.retry = (slot.retry * 2).min(RETRY_MAX);
}

fn needs_refresh(spec: &TargetSpec) -> bool {
    spec.ip.is_none() && spec.address.parse::<IpAddr>().is_err()
}

fn resolve_slot(spec: &TargetSpec, ca: &Arc<Vec<u8>>) -> Result<IpAddr, String> {
    if let Some(ip) = spec.ip {
        return Ok(ip);
    }
    if let Some(doh) = &spec.doh {
        return crate::doh::resolve_a(doh, &spec.address, &spec.egress, spec.timeout, ca)
            .map_err(|e| format!("doh {doh}: {e}"));
    }
    resolve(&spec.address).ok_or_else(|| format!("cannot resolve {}", spec.address))
}

fn spawn_resolve(slot: usize, spec: TargetSpec, ca: &Arc<Vec<u8>>, tx: &mpsc::Sender<ResolveResult>) {
    let ca = ca.clone();
    let tx2 = tx.clone();
    let tx_fail = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("icmp-resolve".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let res = resolve_slot(&spec, &ca);
            let _ = tx2.send((slot, res));
        });
    if let Err(e) = spawned {
        let _ = tx_fail.send((slot, Err(format!("spawn resolver: {e}"))));
    }
}

fn ensure_socket(
    sockets: &mut Vec<(Egress, bool, Arc<Socket>)>,
    states: &Arc<Mutex<Vec<Option<Shared>>>>,
    egress: &Egress,
    v6: bool,
) -> Result<usize, String> {
    if let Some(i) = sockets.iter().position(|(e, v, _)| e == egress && *v == v6) {
        return Ok(i);
    }
    let (domain, proto) = if v6 {
        (Domain::IPV6, Protocol::ICMPV6)
    } else {
        (Domain::IPV4, Protocol::ICMPV4)
    };
    let s = Socket::new(domain, Type::RAW, Some(proto)).map_err(|e| format!("socket: {e}"))?;
    egress::apply(&s, egress).map_err(|e| format!("egress: {e}"))?;
    let sock = Arc::new(s);
    let states = states.clone();
    let sock2 = sock.clone();
    std::thread::Builder::new()
        .name("icmp-recv".into())
        .stack_size(64 * 1024)
        .spawn(move || recv_loop(&sock2, states, v6))
        .map_err(|e| format!("recv thread: {e}"))?;
    sockets.push((egress.clone(), v6, sock));
    Ok(sockets.len() - 1)
}

fn recv_loop(sock: &Socket, states: Arc<Mutex<Vec<Option<Shared>>>>, v6: bool) {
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
        let Some(r) = ({
            let guard = states.lock().unwrap();
            match guard.get(id as usize) {
                Some(Some(r)) => Some(r.clone()),
                _ => None,
            }
        }) else {
            continue;
        };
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
