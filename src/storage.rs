use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::StorageConfig;
use crate::store::{Bucket, Sample};

const RAW_REC: usize = 20;
const BUCKET_REC: usize = 32;
const DAY: u64 = 86400;
const MONTH: u64 = 30 * DAY;
const YEAR: u64 = 365 * DAY;

pub struct Loaded {
    pub raw: Vec<Sample>,
    pub m5: Vec<Bucket>,
    pub h1: Vec<Bucket>,
}

pub struct Storage {
    flush: Duration,
    ret_raw: Duration,
    ret_m5: Duration,
    ret_h1: Duration,
    dirs: HashMap<String, (PathBuf, u64)>,
    pending: HashMap<PathBuf, Vec<u8>>,
    swept_at: u64,
}

impl Storage {
    pub fn open(root: &Path, cfg: &StorageConfig, targets: &[(String, String)]) -> Result<(Storage, HashMap<String, Loaded>), String> {
        let (flush, _fsync, ret_raw, ret_m5, ret_h1) = cfg.parsed()?;
        fs::create_dir_all(root).map_err(|e| format!("storage: cannot create {}: {e}", root.display()))?;
        let mut st = Storage {
            flush,
            ret_raw,
            ret_m5,
            ret_h1,
            dirs: HashMap::new(),
            pending: HashMap::new(),
            swept_at: 0,
        };
        let now = now_s();
        let mut loaded = HashMap::new();
        for (name, key) in targets {
            let id = fnv64(key.as_bytes());
            let dir = root.join(format!("{id:016x}"));
            fs::create_dir_all(dir.join("raw")).map_err(|e| format!("storage: {e}"))?;
            fs::create_dir_all(dir.join("r5m")).map_err(|e| format!("storage: {e}"))?;
            fs::create_dir_all(dir.join("r1h")).map_err(|e| format!("storage: {e}"))?;
            let meta = dir.join("meta");
            if !meta.exists() {
                fs::write(&meta, format!("{name}\n{key}\n")).map_err(|e| format!("storage: {e}"))?;
            }
            loaded.insert(
                name.clone(),
                Loaded {
                    raw: st.load(&dir, "raw", RAW_REC, DAY, st.ret_raw, now, decode_sample),
                    m5: st.load(&dir, "r5m", BUCKET_REC, MONTH, st.ret_m5, now, decode_bucket),
                    h1: st.load(&dir, "r1h", BUCKET_REC, YEAR, st.ret_h1, now, decode_bucket),
                },
            );
            st.dirs.insert(name.clone(), (dir, id));
        }
        st.swept_at = now;
        Ok((st, loaded))
    }

    pub fn sample(&mut self, name: &str, s: &Sample) {
        let Some((dir, _)) = self.dirs.get(name) else { return };
        let path = dir.join("raw").join(format!("{}.bin", s.ts / DAY));
        self.pending.entry(path).or_default().extend_from_slice(&encode_sample(s));
    }

    pub fn bucket(&mut self, name: &str, kind: u8, b: &Bucket) {
        let Some((dir, _)) = self.dirs.get(name) else { return };
        let (sub, len) = match kind {
            5 => ("r5m", MONTH),
            _ => ("r1h", YEAR),
        };
        let path = dir.join(sub).join(format!("{}.bin", b.ts / len));
        self.pending.entry(path).or_default().extend_from_slice(&encode_bucket(b));
    }

    pub fn take_pending(&mut self) -> Vec<(PathBuf, Vec<u8>)> {
        self.pending.drain().collect()
    }

    pub fn sweep(&mut self, now: u64) -> usize {
        let mut removed = 0;
        for (dir, _) in self.dirs.values() {
            for (sub, len, ret) in [("raw", DAY, self.ret_raw), ("r5m", MONTH, self.ret_m5), ("r1h", YEAR, self.ret_h1)] {
                let cutoff = now.saturating_sub(ret.as_secs());
                if let Ok(rd) = fs::read_dir(dir.join(sub)) {
                    for e in rd.flatten() {
                        let stem = e.file_name().to_string_lossy().trim_end_matches(".bin").to_string();
                        if let Ok(seg) = stem.parse::<u64>() {
                            if (seg + 1) * len <= cutoff && fs::remove_file(e.path()).is_ok() {
                                removed += 1;
                            }
                        }
                    }
                }
            }
        }
        self.swept_at = now;
        removed
    }

    pub fn should_sweep(&self, now: u64) -> bool {
        now >= self.swept_at + DAY
    }

    pub fn flush_interval(&self) -> Duration {
        self.flush
    }

    #[allow(clippy::too_many_arguments)]
    fn load<T>(
        &self,
        dir: &Path,
        sub: &str,
        rec: usize,
        seg_len: u64,
        retention: Duration,
        now: u64,
        decode: fn(&[u8]) -> T,
    ) -> Vec<T> {
        let cutoff = now.saturating_sub(retention.as_secs());
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(dir.join(sub)) else { return out };
        let mut segs: Vec<(u64, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let stem = e.file_name().to_string_lossy().trim_end_matches(".bin").to_string();
                stem.parse::<u64>().ok().map(|s| (s, e.path()))
            })
            .collect();
        segs.sort_by_key(|(s, _)| *s);
        for (seg, path) in segs {
            if (seg + 1) * seg_len <= cutoff {
                let _ = fs::remove_file(&path);
                continue;
            }
            let mut buf = Vec::new();
            if fs::File::open(&path).and_then(|mut f| f.read_to_end(&mut buf)).is_err() {
                continue;
            }
            let n = buf.len() / rec * rec;
            for chunk in buf[..n].chunks_exact(rec) {
                out.push(decode(chunk));
            }
        }
        out
    }
}

pub fn write_batch(files: Vec<(PathBuf, Vec<u8>)>, fsync: bool) -> usize {
    let mut written = 0;
    for (path, bytes) in files {
        if bytes.is_empty() {
            continue;
        }
        let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) else { continue };
        if f.write_all(&bytes).is_err() {
            continue;
        }
        if fsync && f.sync_data().is_err() {
            continue;
        }
        written += bytes.len();
    }
    written
}

pub fn target_key(spec: &crate::config::TargetSpec) -> String {
    format!("{:?}|{}|{:?}", spec.probe, spec.address, spec.egress)
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn fnv64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for x in b {
        h ^= *x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn encode_sample(s: &Sample) -> [u8; RAW_REC] {
    let mut b = [0u8; RAW_REC];
    b[0..4].copy_from_slice(&(s.ts as u32).to_le_bytes());
    b[4..6].copy_from_slice(&s.sent.to_le_bytes());
    b[6..8].copy_from_slice(&s.recv.to_le_bytes());
    b[8..12].copy_from_slice(&s.min.to_le_bytes());
    b[12..16].copy_from_slice(&s.max.to_le_bytes());
    b[16..20].copy_from_slice(&s.median.to_le_bytes());
    b
}

fn decode_sample(b: &[u8]) -> Sample {
    Sample {
        ts: u32::from_le_bytes(b[0..4].try_into().unwrap()) as u64,
        sent: u16::from_le_bytes(b[4..6].try_into().unwrap()),
        recv: u16::from_le_bytes(b[6..8].try_into().unwrap()),
        min: u32::from_le_bytes(b[8..12].try_into().unwrap()),
        max: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        median: u32::from_le_bytes(b[16..20].try_into().unwrap()),
    }
}

fn encode_bucket(b: &Bucket) -> [u8; BUCKET_REC] {
    let mut o = [0u8; BUCKET_REC];
    o[0..4].copy_from_slice(&(b.ts as u32).to_le_bytes());
    o[4..6].copy_from_slice(&(b.cycles as u16).to_le_bytes());
    o[6..8].copy_from_slice(&b.med_n.to_le_bytes());
    o[8..12].copy_from_slice(&b.lost_sum.to_le_bytes());
    o[12..16].copy_from_slice(&b.sent_sum.to_le_bytes());
    o[16..20].copy_from_slice(&b.min.to_le_bytes());
    o[20..24].copy_from_slice(&b.max.to_le_bytes());
    o[24..32].copy_from_slice(&b.med_sum.to_le_bytes());
    o
}

fn decode_bucket(b: &[u8]) -> Bucket {
    Bucket {
        ts: u32::from_le_bytes(b[0..4].try_into().unwrap()) as u64,
        cycles: u16::from_le_bytes(b[4..6].try_into().unwrap()) as u32,
        med_n: u16::from_le_bytes(b[6..8].try_into().unwrap()),
        lost_sum: u32::from_le_bytes(b[8..12].try_into().unwrap()),
        sent_sum: u32::from_le_bytes(b[12..16].try_into().unwrap()),
        min: u32::from_le_bytes(b[16..20].try_into().unwrap()),
        max: u32::from_le_bytes(b[20..24].try_into().unwrap()),
        med_sum: u64::from_le_bytes(b[24..32].try_into().unwrap()),
    }
}
