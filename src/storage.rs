use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{StorageConfig, TargetSpec};
use crate::store::{Bucket, Granularity, Sample};

const RAW_REC: usize = 20;
const BUCKET_REC: usize = 32;
const DAY: u64 = 86400;
const MONTH: u64 = 30 * DAY;
const YEAR: u64 = 365 * DAY;
const FORMAT_MARKER: &str = "format-v2";
const MAX_DEFERRED_BYTES: usize = 8 * 1024 * 1024;

pub struct Loaded {
    pub raw: Vec<Sample>,
    pub m5: Vec<Bucket>,
    pub h1: Vec<Bucket>,
}

#[derive(Clone, Debug, Default)]
pub struct StorageStats {
    pub last_flush_at: u64,
    pub last_flush_ok: bool,
    pub last_flush_error: Option<String>,
    pub pending_bytes: usize,
    pub deferred_bytes: usize,
    pub last_sweep_at: u64,
}

pub struct Storage {
    flush: Duration,
    ret_raw: Duration,
    ret_m5: Duration,
    ret_h1: Duration,
    dirs: HashMap<String, (PathBuf, u64)>,
    pending: HashMap<PathBuf, Vec<u8>>,
    deferred: HashMap<PathBuf, Vec<u8>>,
    swept_at: u64,
    last_flush_at: u64,
    last_flush_ok: bool,
    last_flush_error: Option<String>,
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
            deferred: HashMap::new(),
            swept_at: 0,
            last_flush_at: 0,
            last_flush_ok: false,
            last_flush_error: None,
        };
        let now = now_s();
        let mut loaded = HashMap::new();
        for (name, key) in targets {
            let id = fnv64(key.as_bytes());
            let dir = root.join(format!("{id:016x}"));
            fs::create_dir_all(&dir).map_err(|e| format!("storage: {e}"))?;
            prepare_target_dir(&dir)?;
            let meta = dir.join("meta");
            let meta_text = format!("{name}\n{key}\n");
            if fs::read_to_string(&meta).ok().as_deref() != Some(meta_text.as_str()) {
                fs::write(&meta, meta_text).map_err(|e| format!("storage: {e}"))?;
            }
            loaded.insert(
                name.clone(),
                Loaded {
                    raw: st.load(&dir, "raw", RAW_REC, DAY, 0, st.ret_raw, now, decode_sample, sample_ts),
                    m5: st.load(&dir, "r5m", BUCKET_REC, MONTH, 300, st.ret_m5, now, decode_bucket, bucket_ts),
                    h1: st.load(&dir, "r1h", BUCKET_REC, YEAR, 3600, st.ret_h1, now, decode_bucket, bucket_ts),
                },
            );
            st.dirs.insert(name.clone(), (dir, id));
        }
        st.swept_at = now;
        Ok((st, loaded))
    }

    /// Open storage for configured targets, migrating unambiguous legacy
    /// fingerprint-keyed directories to the stable target-name key.
    pub fn open_specs(root: &Path, cfg: &StorageConfig, specs: &[TargetSpec]) -> Result<(Storage, HashMap<String, Loaded>), String> {
        fs::create_dir_all(root).map_err(|e| format!("storage: cannot create {}: {e}", root.display()))?;
        let mut legacy_counts: HashMap<String, usize> = HashMap::new();
        for s in specs {
            *legacy_counts.entry(legacy_target_key(s)).or_insert(0) += 1;
        }
        for s in specs {
            let new_key = target_key(s);
            let new_dir = root.join(format!("{:016x}", fnv64(new_key.as_bytes())));
            if new_dir.exists() {
                continue;
            }
            let lk = legacy_target_key(s);
            if legacy_counts.get(&lk).copied() != Some(1) {
                continue;
            }
            let mut found: Option<PathBuf> = None;
            let mut multiple = false;
            if let Ok(rd) = fs::read_dir(root) {
                for e in rd.flatten() {
                    let p = e.path();
                    if !p.is_dir() || p == new_dir {
                        continue;
                    }
                    let Ok(text) = fs::read_to_string(p.join("meta")) else { continue };
                    let mut lines = text.lines();
                    if lines.next() == Some(s.name.as_str()) && lines.next() == Some(lk.as_str()) {
                        if found.is_some() {
                            multiple = true;
                            break;
                        }
                        found = Some(p);
                    }
                }
            }
            if multiple {
                eprintln!("pinggrid: storage: ambiguous legacy directory for {}; starting fresh", s.name);
                continue;
            }
            if let Some(old) = found {
                if let Err(e) = fs::rename(&old, &new_dir) {
                    eprintln!("pinggrid: storage: cannot migrate legacy data for {}: {e}", s.name);
                }
            }
        }
        let targets: Vec<(String, String)> = specs
            .iter()
            .map(|s| (s.name.clone(), target_key(s)))
            .collect();
        Storage::open(root, cfg, &targets)
    }

    pub fn sample(&mut self, name: &str, s: &Sample) {
        let Some((dir, _)) = self.dirs.get(name) else { return };
        let path = dir.join("raw").join(format!("{}.bin", s.ts / DAY));
        self.pending.entry(path).or_default().extend_from_slice(&encode_sample(s));
    }

    pub fn bucket(&mut self, name: &str, kind: Granularity, b: &Bucket) {
        let Some((dir, _)) = self.dirs.get(name) else { return };
        let (sub, len) = match kind {
            Granularity::M1 => return,
            Granularity::M5 => ("r5m", MONTH),
            Granularity::H1 => ("r1h", YEAR),
        };
        let path = dir.join(sub).join(format!("{}.bin", b.ts / len));
        self.pending.entry(path).or_default().extend_from_slice(&encode_bucket(b));
    }

    #[allow(dead_code)]
    pub fn take_pending(&mut self) -> Vec<(PathBuf, Vec<u8>)> {
        self.pending.drain().collect()
    }

    /// Flush pending writes, requeueing files that could not be written for a
    /// bounded retry on the next flush. Bytes successfully written (even if
    /// fsync failed) are never appended a second time.
    pub fn flush(&mut self, fsync: bool) -> usize {
        let pending = self.pending.drain().collect::<Vec<_>>();
        let mut combined: HashMap<PathBuf, Vec<u8>> = std::mem::take(&mut self.deferred);
        for (path, bytes) in pending {
            combined.entry(path).or_default().extend_from_slice(&bytes);
        }
        let files: Vec<(PathBuf, Vec<u8>)> = combined.into_iter().collect();
        let (written, failed) = write_batch_result(files, fsync);
        let failed_count = failed.len();
        let mut deferred_bytes = 0;
        for (path, bytes) in failed {
            let entry = self.deferred.entry(path).or_default();
            entry.extend_from_slice(&bytes);
            deferred_bytes += entry.len();
        }
        self.last_flush_at = now_s();
        if deferred_bytes > MAX_DEFERRED_BYTES {
            eprintln!(
                "pinggrid: storage: dropping {} bytes of deferred writes after repeated failures",
                deferred_bytes
            );
            self.deferred.clear();
            self.last_flush_ok = false;
            self.last_flush_error = Some(format!("deferred writes exceeded {} bytes", MAX_DEFERRED_BYTES));
        } else if failed_count > 0 {
            self.last_flush_ok = false;
            self.last_flush_error = Some(format!("{failed_count} file(s) failed to write; will retry"));
        } else if self.deferred.is_empty() {
            self.last_flush_ok = true;
            self.last_flush_error = None;
        } else {
            self.last_flush_ok = false;
        }
        written
    }

    pub fn stats(&self) -> StorageStats {
        StorageStats {
            last_flush_at: self.last_flush_at,
            last_flush_ok: self.last_flush_ok,
            last_flush_error: self.last_flush_error.clone(),
            pending_bytes: self.pending.values().map(Vec::len).sum(),
            deferred_bytes: self.deferred.values().map(Vec::len).sum(),
            last_sweep_at: self.swept_at,
        }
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
        bucket_span: u64,
        retention: Duration,
        now: u64,
        decode: fn(&[u8]) -> T,
        ts_of: fn(&T) -> u64,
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
            if seg.saturating_add(1).saturating_mul(seg_len) <= cutoff {
                let _ = fs::remove_file(&path);
                continue;
            }
            let Ok(file) = fs::File::open(&path) else { continue };
            let mut reader = BufReader::new(file);
            let mut buf = vec![0u8; rec * 1024];
            loop {
                let mut filled = 0;
                let mut eof = false;
                while filled < buf.len() {
                    match reader.read(&mut buf[filled..]) {
                        Ok(0) => {
                            eof = true;
                            break;
                        }
                        Ok(n) => filled += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            filled = 0;
                            eof = true;
                            break;
                        }
                    }
                }
                let complete = filled / rec * rec;
                for chunk in buf[..complete].chunks_exact(rec) {
                    let item = decode(chunk);
                    let ts = ts_of(&item);
                    let keep = if bucket_span == 0 {
                        ts >= cutoff
                    } else {
                        ts.saturating_add(bucket_span) > cutoff
                    };
                    if keep {
                        out.push(item);
                    }
                }
                if eof || filled < buf.len() {
                    break;
                }
            }
        }
        out
    }
}

fn prepare_target_dir(dir: &Path) -> Result<(), String> {
    let marker = dir.join(FORMAT_MARKER);
    if marker.exists() {
        for sub in ["raw", "r5m", "r1h"] {
            fs::create_dir_all(dir.join(sub)).map_err(|e| format!("storage: {e}"))?;
        }
        return Ok(());
    }
    // v0.1.0 wrote 1m buckets into r1h alongside 1h buckets, so those files
    // cannot be split reliably. Keep them aside and rebuild 1h from raw.
    let r1h = dir.join("r1h");
    if r1h.is_dir() && dir_has_entries(&r1h) {
        let mut legacy = dir.join("r1h.legacy");
        let mut n = 1u32;
        while legacy.exists() {
            legacy = dir.join(format!("r1h.legacy.{n}"));
            n += 1;
        }
        fs::rename(&r1h, &legacy)
            .map_err(|e| format!("storage: cannot quarantine legacy {}: {e}", r1h.display()))?;
        eprintln!("pinggrid: storage: moved legacy mixed r1h data to {}", legacy.display());
    }
    for sub in ["raw", "r5m", "r1h"] {
        fs::create_dir_all(dir.join(sub)).map_err(|e| format!("storage: {e}"))?;
    }
    fs::write(&marker, "2\n").map_err(|e| format!("storage: {e}"))?;
    Ok(())
}

fn dir_has_entries(dir: &Path) -> bool {
    fs::read_dir(dir).map(|mut it| it.next().is_some()).unwrap_or(false)
}

#[allow(dead_code)]
pub fn write_batch(files: Vec<(PathBuf, Vec<u8>)>, fsync: bool) -> usize {
    write_batch_result(files, fsync).0
}

pub fn write_batch_result(
    files: Vec<(PathBuf, Vec<u8>)>,
    fsync: bool,
) -> (usize, Vec<(PathBuf, Vec<u8>)>) {
    let mut written = 0;
    let mut failed = Vec::new();
    for (path, bytes) in files {
        if bytes.is_empty() {
            continue;
        }
        let mut f = match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("pinggrid: storage cannot open {}: {e}", path.display());
                failed.push((path, bytes));
                continue;
            }
        };
        let orig_len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if let Err(e) = f.write_all(&bytes) {
            eprintln!("pinggrid: storage write {}: {e}", path.display());
            if let Err(re) = f.set_len(orig_len) {
                eprintln!(
                    "pinggrid: storage rollback {}: {re}; dropping batch",
                    path.display()
                );
            } else {
                failed.push((path, bytes));
            }
            continue;
        }
        if fsync {
            if let Err(e) = f.sync_data() {
                eprintln!("pinggrid: storage fsync {}: {e}", path.display());
                // Data was written; requeueing would duplicate it.
            }
        }
        written += bytes.len();
    }
    (written, failed)
}

pub fn target_key(spec: &TargetSpec) -> String {
    spec.name.clone()
}

pub fn legacy_target_key(spec: &TargetSpec) -> String {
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

fn sample_ts(s: &Sample) -> u64 {
    s.ts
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

fn bucket_ts(b: &Bucket) -> u64 {
    b.ts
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
        persisted: true,
    }
}
