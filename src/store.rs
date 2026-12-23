use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::TargetSpec;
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
}

impl Bucket {
    pub fn loss(&self) -> f32 {
        if self.sent_sum == 0 {
            0.0
        } else {
            self.lost_sum as f32 / self.sent_sum as f32
        }
    }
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

    fn push(&mut self, s: Sample) -> Vec<(u8, Bucket)> {
        if self.raw.len() >= self.raw_cap {
            self.raw.pop_front();
        }
        self.raw.push_back(s);
        let mut closed = Vec::new();
        bucket(&mut self.m1, 60, M1_CAP, s, 1, &mut closed);
        bucket(&mut self.m5, 300, M5_CAP, s, 5, &mut closed);
        bucket(&mut self.h1, 3600, H1_CAP, s, 60, &mut closed);
        closed
    }

    fn load(&mut self, mut raw: Vec<Sample>, m5: Vec<Bucket>, h1: Vec<Bucket>) {
        raw.sort_by_key(|s| s.ts);
        if raw.len() > self.raw_cap {
            raw.drain(..raw.len() - self.raw_cap);
        }
        self.m1 = rebuild(&raw, 60, M1_CAP, None);
        self.m5 = rebuild(&raw, 300, M5_CAP, Some(m5));
        self.h1 = rebuild(&raw, 3600, H1_CAP, Some(h1));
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
    Bucket { ts, cycles: 0, med_n: 0, lost_sum: 0, sent_sum: 0, min: 0, max: 0, med_sum: 0 }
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
    let mut map: BTreeMap<u64, Bucket> = persisted.unwrap_or_default().into_iter().map(|b| (b.ts, b)).collect();
    for s in raw {
        let start = s.ts / size * size;
        accumulate(map.entry(start).or_insert_with(|| empty_bucket(start)), s);
    }
    let mut v: Vec<Bucket> = map.into_values().collect();
    let n = v.len();
    if n > cap {
        v.drain(..n - cap);
    }
    v.into()
}

fn bucket(q: &mut VecDeque<Bucket>, size: u64, cap: usize, s: Sample, kind: u8, closed: &mut Vec<(u8, Bucket)>) {
    let start = s.ts / size * size;
    match q.back_mut() {
        Some(b) if b.ts == start => accumulate(b, &s),
        _ => {
            if let Some(prev) = q.back() {
                closed.push((kind, *prev));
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

pub struct Store {
    series: HashMap<String, Series>,
    pub order: Vec<(String, String)>,
    storage: Option<Arc<Mutex<Storage>>>,
    alert_tx: Option<Sender<(String, Sample)>>,
}

pub type StoreHandle = Arc<Mutex<Store>>;

impl Store {
    pub fn new(
        specs: &[TargetSpec],
        storage: Option<Arc<Mutex<Storage>>>,
        loaded: HashMap<String, Loaded>,
        alert_tx: Option<Sender<(String, Sample)>>,
    ) -> StoreHandle {
        let mut series = HashMap::new();
        let mut order = Vec::new();
        for s in specs {
            let mut sr = Series::new(s.interval);
            if let Some(l) = loaded.get(&s.name) {
                sr.load(l.raw.clone(), l.m5.clone(), l.h1.clone());
            }
            series.insert(s.name.clone(), sr);
            order.push((s.name.clone(), s.group.clone()));
        }
        Arc::new(Mutex::new(Store { series, order, storage, alert_tx }))
    }

    pub fn push(&mut self, name: &str, s: Sample) {
        let Some(sr) = self.series.get_mut(name) else { return };
        let closed = sr.push(s);
        if let Some(st) = &self.storage {
            let mut st = st.lock().unwrap();
            st.sample(name, &s);
            for (kind, b) in closed {
                st.bucket(name, kind, &b);
            }
        }
        if let Some(tx) = &self.alert_tx {
            let _ = tx.send((name.to_string(), s));
        }
    }

    pub fn get(&self, name: &str) -> Option<&Series> {
        self.series.get(name)
    }
}
