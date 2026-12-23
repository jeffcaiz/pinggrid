use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::config::TargetSpec;
use crate::log::dlog;
use crate::storage::{Loaded, Storage};

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub ts: u64,
    pub sent: u16,
    pub recv: u16,
    pub min: u32,
    pub max: u32,
    pub median: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Bucket {
    pub ts: u64,
    pub cycles: u32,
    pub med_n: u16,
    pub lost_sum: u32,
    pub sent_sum: u32,
    pub min: u32,
    pub max: u32,
    pub med_sum: u64,
    pub persisted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Granularity {
    M1,
    M5,
    H1,
}

impl Bucket {
    pub fn loss(&self) -> f32 {
        if self.sent_sum == 0 {
            0.0
        } else {
            self.lost_sum as f32 / self.sent_sum as f32
        }
    }
    /// Arithmetic mean of valid per-cycle medians in this bucket.
    pub fn median(&self) -> u32 {
        if self.med_n == 0 {
            0
        } else {
            (self.med_sum / self.med_n as u64) as u32
        }
    }
}

const M1_CAP: usize = 6 * 60;
const M5_CAP: usize = 2 * 24 * 12;
const H1_CAP: usize = 90 * 24;

pub struct Series {
    pub raw: VecDeque<Sample>,
    pub m1: VecDeque<Bucket>,
    pub m5: VecDeque<Bucket>,
    pub h1: VecDeque<Bucket>,
    raw_cap: usize,
}

impl Series {
    fn new(interval: Duration) -> Self {
        let raw_cap = (7200.0 / interval.as_secs_f64().max(1.0)).ceil() as usize;
        Self {
            raw: VecDeque::new(),
            m1: VecDeque::new(),
            m5: VecDeque::new(),
            h1: VecDeque::new(),
            raw_cap: raw_cap.max(2),
        }
    }

    fn push(&mut self, s: Sample) -> Vec<(Granularity, Bucket)> {
        if self.raw.len() >= self.raw_cap {
            self.raw.pop_front();
        }
        self.raw.push_back(s);
        let mut closed = Vec::new();
        bucket(&mut self.m1, 60, M1_CAP, s, Granularity::M1, &mut closed);
        bucket(&mut self.m5, 300, M5_CAP, s, Granularity::M5, &mut closed);
        bucket(&mut self.h1, 3600, H1_CAP, s, Granularity::H1, &mut closed);
        closed
    }

    fn load(&mut self, mut raw: Vec<Sample>, m5: Vec<Bucket>, h1: Vec<Bucket>) {
        raw.sort_by_key(|s| s.ts);
        // Rebuild all granularities from the full loaded raw window before
        // trimming raw to its in-memory cap; m1 is derived from raw.
        self.m1 = rebuild(&raw, 60, M1_CAP, None);
        self.m5 = rebuild(&raw, 300, M5_CAP, Some(m5));
        self.h1 = rebuild(&raw, 3600, H1_CAP, Some(h1));
        if raw.len() > self.raw_cap {
            raw.drain(..raw.len() - self.raw_cap);
        }
        self.raw = raw.into();
    }

    pub fn buckets(&self, which: &str) -> Option<&VecDeque<Bucket>> {
        match which {
            "1m" => Some(&self.m1),
            "5m" => Some(&self.m5),
            "1h" => Some(&self.h1),
            _ => None,
        }
    }
}

fn empty_bucket(ts: u64) -> Bucket {
    Bucket { ts, cycles: 0, med_n: 0, lost_sum: 0, sent_sum: 0, min: 0, max: 0, med_sum: 0, persisted: false }
}

fn accumulate(b: &mut Bucket, s: &Sample) {
    b.cycles += 1;
    b.lost_sum += s.sent.saturating_sub(s.recv) as u32;
    b.sent_sum += s.sent as u32;
    if s.median > 0 {
        b.med_n += 1;
        b.med_sum += s.median as u64;
    }
    if s.min > 0 {
        b.min = if b.min > 0 { b.min.min(s.min) } else { s.min };
    }
    b.max = b.max.max(s.max);
}

fn rebuild(raw: &[Sample], size: u64, cap: usize, persisted: Option<Vec<Bucket>>) -> VecDeque<Bucket> {
    // A persisted bucket is authoritative for its timestamp: it was written
    // when closed, so raw samples in the same bucket must not be added again.
    let mut map: BTreeMap<u64, Bucket> = persisted
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b.ts % size == 0)
        .map(|b| (b.ts, b))
        .collect();
    let mut from_raw: BTreeMap<u64, Bucket> = BTreeMap::new();
    for s in raw {
        let start = s.ts / size * size;
        if map.contains_key(&start) {
            continue;
        }
        accumulate(from_raw.entry(start).or_insert_with(|| empty_bucket(start)), s);
    }
    map.extend(from_raw);
    let mut v: Vec<Bucket> = map.into_values().collect();
    let n = v.len();
    if n > cap {
        v.drain(..n - cap);
    }
    v.into()
}

fn bucket(q: &mut VecDeque<Bucket>, size: u64, cap: usize, s: Sample, kind: Granularity, closed: &mut Vec<(Granularity, Bucket)>) {
    let start = s.ts / size * size;
    match q.back_mut() {
        Some(b) if b.ts == start => accumulate(b, &s),
        _ => {
            if kind != Granularity::M1 {
                if let Some(prev) = q.back_mut() {
                    if !prev.persisted {
                        prev.persisted = true;
                        closed.push((kind, *prev));
                    }
                }
            }
            if q.len() >= cap {
                q.pop_front();
            }
            let mut b = empty_bucket(start);
            accumulate(&mut b, &s);
            q.push_back(b);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Health {
    pub last_error: Option<String>,
    pub error_at: u64,
    pub resolved_ip: Option<IpAddr>,
}

pub struct Store {
    series: HashMap<String, Series>,
    pub order: Vec<(String, String)>,
    storage: Option<Arc<Mutex<Storage>>>,
    alert_tx: Option<SyncSender<(String, Sample)>>,
    health: HashMap<String, Health>,
    last_complete: HashMap<String, u64>,
    alert_delivery: Option<crate::alerts::DeliveryHealth>,
    started: Instant,
}

pub type StoreHandle = Arc<Mutex<Store>>;

impl Store {
    pub fn new(
        specs: &[TargetSpec],
        storage: Option<Arc<Mutex<Storage>>>,
        mut loaded: HashMap<String, Loaded>,
        alert_tx: Option<SyncSender<(String, Sample)>>,
    ) -> StoreHandle {
        let mut series = HashMap::new();
        let mut order = Vec::new();
        for s in specs {
            let mut sr = Series::new(s.interval);
            if let Some(l) = loaded.remove(&s.name) {
                sr.load(l.raw, l.m5, l.h1);
            }
            series.insert(s.name.clone(), sr);
            order.push((s.name.clone(), s.group.clone()));
        }
        Arc::new(Mutex::new(Store {
            series,
            order,
            storage,
            alert_tx,
            health: HashMap::new(),
            last_complete: HashMap::new(),
            alert_delivery: None,
            started: Instant::now(),
        }))
    }

    pub fn push(&mut self, name: &str, s: Sample) {
        let Some(sr) = self.series.get_mut(name) else { return };
        let closed = sr.push(s);
        self.last_complete.insert(name.to_string(), now_s());
        if let Some(st) = &self.storage {
            let mut st = st.lock().unwrap();
            st.sample(name, &s);
            for (kind, b) in closed {
                st.bucket(name, kind, &b);
            }
        }
        if let Some(tx) = &self.alert_tx {
            if tx.try_send((name.to_string(), s)).is_err() {
                dlog!("alert sample queue full; dropping sample for {name}");
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<&Series> {
        self.series.get(name)
    }

    pub fn set_error(&mut self, name: &str, msg: String) {
        let h = self.health.entry(name.to_string()).or_default();
        h.last_error = Some(msg);
        h.error_at = now_s();
    }

    pub fn set_resolved(&mut self, name: &str, ip: IpAddr) {
        self.health.entry(name.to_string()).or_default().resolved_ip = Some(ip);
    }

    pub fn clear_error(&mut self, name: &str) {
        if let Some(h) = self.health.get_mut(name) {
            h.last_error = None;
            h.error_at = 0;
        }
    }

    pub fn health(&self, name: &str) -> Option<&Health> {
        self.health.get(name)
    }

    pub fn last_complete(&self, name: &str) -> u64 {
        self.last_complete.get(name).copied().unwrap_or(0)
    }

    pub fn set_alert_delivery(&mut self, delivery: crate::alerts::DeliveryHealth) {
        self.alert_delivery = Some(delivery);
    }

    pub fn alert_delivery(&self) -> Option<crate::alerts::DeliveryStats> {
        self.alert_delivery
            .as_ref()
            .map(|d| d.lock().unwrap().clone())
    }

    pub fn storage_stats(&self) -> Option<crate::storage::StorageStats> {
        self.storage
            .as_ref()
            .map(|st| st.lock().unwrap().stats())
    }

    pub fn uptime_s(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
