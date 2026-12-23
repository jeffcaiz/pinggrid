pub mod http;
pub mod icmp;
pub mod tcp;

use std::sync::Arc;
use std::time::Instant;

use crate::config::TargetSpec;
use crate::store::StoreHandle;

pub fn spawn_all(specs: Vec<TargetSpec>, store: StoreHandle, ca: Arc<Vec<u8>>) {
    let (icmp, rest): (Vec<TargetSpec>, Vec<TargetSpec>) = specs
        .into_iter()
        .partition(|s| s.probe == crate::config::ProbeKind::Icmp);
    if !icmp.is_empty() {
        icmp::run(icmp, store.clone(), ca.clone());
    }
    for spec in rest {
        match spec.probe {
            crate::config::ProbeKind::Tcp => { tokio::spawn(tcp::run(spec, store.clone(), ca.clone())); }
            crate::config::ProbeKind::Http => { tokio::spawn(http::run(spec, store.clone(), ca.clone())); }
            crate::config::ProbeKind::Icmp => unreachable!(),
        }
    }
}

pub fn cycle_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn finish(rtts: &[u32]) -> (u16, u32, u32, u32) {
    let mut sorted: Vec<u32> = rtts.iter().copied().filter(|r| *r > 0).collect();
    sorted.sort_unstable();
    let recv = sorted.len() as u16;
    let min = sorted.first().copied().unwrap_or(0);
    let max = sorted.last().copied().unwrap_or(0);
    let median = if sorted.is_empty() {
        0
    } else {
        let n = sorted.len();
        if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2 }
    };
    (recv, min, max, median)
}

pub fn pause(interval: std::time::Duration, started: Instant) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    let elapsed = started.elapsed();
    Box::pin(async move {
        if elapsed < interval {
            tokio::time::sleep(interval - elapsed).await;
        }
    })
}
