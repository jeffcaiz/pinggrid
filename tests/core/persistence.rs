use super::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "pinggrid-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// Use the same file writer and recovery path as the daemon, without timers.
fn restart(cfg: Config, populate: impl FnOnce(&mut store::Store)) -> store::StoreHandle {
    let root = TempDir::new();
    let specs = cfg.specs().unwrap();
    let targets: Vec<_> = specs
        .iter()
        .map(|s| (s.name.clone(), storage::target_key(s)))
        .collect();
    let open = || storage::Storage::open(&root.0, &cfg.storage, &targets).unwrap();
    let (disk, loaded) = open();
    let disk = Arc::new(Mutex::new(disk));
    let handle = store::Store::new(&specs, Some(disk.clone()), loaded, None);
    populate(&mut handle.lock().unwrap());
    let files = disk.lock().unwrap().take_pending();
    let expected: usize = files.iter().map(|(_, bytes)| bytes.len()).sum();
    assert!(expected > 0);
    assert_eq!(storage::write_batch(files, true), expected);
    let (_, loaded) = open();
    store::Store::new(&specs, None, loaded, None)
}

fn six_hours() -> store::StoreHandle {
    // Keep all samples safely inside retention even at an hour/day boundary.
    let cfg = config(&format!("[storage]\nraw_retention = \"8h\"\n{TARGET}"));
    let base = probe::cycle_ts() / 3600 * 3600 - 6 * 3600;
    restart(cfg, |store| {
        for i in 0..1080 {
            store.push("edge", sample(base + i * 20, 19));
        }
        let s = store.get("edge").unwrap();
        assert_eq!(
            (s.raw.len(), s.m1.len(), s.m5.len(), s.h1.len()),
            (360, 360, 72, 6)
        );
    })
}

#[test]
fn raw_window_survives_restart() {
    let handle = six_hours();
    let store = handle.lock().unwrap();
    let raw = &store.get("edge").unwrap().raw;
    assert_eq!(raw.len(), 360);
    assert_eq!(raw.back().unwrap().ts - raw.front().unwrap().ts, 7180);
    assert!(raw
        .iter()
        .all(|s| (s.sent, s.recv, s.median) == (20, 19, 1200)));
}

#[test]
fn six_hour_chart_survives_restart() {
    let handle = six_hours();
    let store = handle.lock().unwrap();
    let minutes = &store.get("edge").unwrap().m1;
    assert_eq!(minutes.len(), 360);
    assert!(minutes.iter().all(|b| b.cycles == 3 && b.ts % 60 == 0));
}

#[test]
fn hourly_chart_contains_only_hourly_buckets() {
    let handle = six_hours();
    let store = handle.lock().unwrap();
    let hours = &store.get("edge").unwrap().h1;
    assert_eq!(hours.len(), 6);
    assert!(hours.iter().all(|b| b.ts % 3600 == 0 && b.cycles == 180));
}

#[test]
fn five_minute_buckets_count_each_cycle_once() {
    let handle = six_hours();
    let store = handle.lock().unwrap();
    let buckets = &store.get("edge").unwrap().m5;
    assert_eq!(buckets.len(), 72);
    for b in buckets {
        assert_eq!(
            (b.cycles, b.sent_sum, b.lost_sum),
            (15, 300, 15),
            "bucket {}",
            b.ts
        );
    }
}

#[test]
fn different_pinned_ips_keep_separate_histories() {
    let cfg = config(
        r#"
[[target]]
name = "cdn-a"
address = "https://example.test/"
probe = "http"
ip = "192.0.2.1"
[[target]]
name = "cdn-b"
address = "https://example.test/"
probe = "http"
ip = "192.0.2.2"
"#,
    );
    let now = probe::cycle_ts();
    let handle = restart(cfg, |store| {
        store.push("cdn-a", sample(now, 20));
        store.push("cdn-b", sample(now, 0));
    });
    let store = handle.lock().unwrap();
    for (name, recv) in [("cdn-a", 20), ("cdn-b", 0)] {
        let raw = &store.get(name).unwrap().raw;
        assert_eq!(raw.len(), 1, "{name} history length");
        assert_eq!(raw[0].recv, recv);
    }
}


fn storage_dir(root: &Path) -> PathBuf {
    let dirs: Vec<_> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    assert_eq!(dirs.len(), 1, "expected one target directory");
    dirs[0].clone()
}

fn bucket_rec(ts: u64, cycles: u32) -> Vec<u8> {
    let mut o = vec![0u8; 32];
    o[0..4].copy_from_slice(&(ts as u32).to_le_bytes());
    o[4..6].copy_from_slice(&(cycles as u16).to_le_bytes());
    o
}

#[test]
fn cross_day_non_aligned_restart_keeps_rollups() {
    let cfg = config(&format!("[storage]\nraw_retention = \"48h\"\n{TARGET}"));
    let day = probe::cycle_ts() / 86400 * 86400;
    let base = day - 2 * 3600 + 17;
    let handle = restart(cfg, |store| {
        for i in 0..720 {
            let recv = if i % 10 == 0 { 19 } else { 20 };
            store.push("edge", sample(base + i * 20, recv));
        }
        let s = store.get("edge").unwrap();
        assert_eq!((s.raw.len(), s.m1.len(), s.m5.len(), s.h1.len()), (360, 240, 48, 4));
    });
    let store = handle.lock().unwrap();
    let s = store.get("edge").unwrap();
    assert_eq!((s.m1.len(), s.m5.len(), s.h1.len()), (240, 48, 4));
    assert!(s.m1.iter().all(|b| b.cycles == 3));
    assert!(s.m5.iter().all(|b| b.cycles == 15));
    assert!(s.h1.iter().all(|b| b.cycles == 180));
    for q in [&s.m1, &s.m5, &s.h1] {
        assert_eq!(q.iter().map(|b| b.cycles).sum::<u32>(), 720);
        assert_eq!(q.iter().map(|b| b.sent_sum).sum::<u32>(), 720 * 20);
        assert_eq!(q.iter().map(|b| b.lost_sum).sum::<u32>(), 72);
    }
}

#[test]
fn consecutive_restarts_do_not_duplicate_buckets() {
    let root = TempDir::new();
    let cfg = config(&format!("[storage]\nraw_retention = \"8h\"\n{TARGET}"));
    let specs = cfg.specs().unwrap();
    let target = (specs[0].name.clone(), storage::target_key(&specs[0]));
    let base = probe::cycle_ts() / 3600 * 3600 - 6 * 3600;
    {
        let (disk, loaded) = storage::Storage::open(&root.0, &cfg.storage, &[target.clone()]).unwrap();
        let disk = Arc::new(Mutex::new(disk));
        let handle = store::Store::new(&specs, Some(disk.clone()), loaded, None);
        {
            let mut st = handle.lock().unwrap();
            for i in 0..1080 {
                st.push("edge", sample(base + i * 20, 19));
            }
        }
        let files = disk.lock().unwrap().take_pending();
        let expected: usize = files.iter().map(|(_, b)| b.len()).sum();
        assert_eq!(storage::write_batch(files, true), expected);
    }
    {
        let (disk, loaded) = storage::Storage::open(&root.0, &cfg.storage, &[target.clone()]).unwrap();
        let disk = Arc::new(Mutex::new(disk));
        let handle = store::Store::new(&specs, Some(disk.clone()), loaded, None);
        {
            let mut st = handle.lock().unwrap();
            st.push("edge", sample(base + 21600, 19));
        }
        let files = disk.lock().unwrap().take_pending();
        let expected: usize = files.iter().map(|(_, b)| b.len()).sum();
        assert_eq!(storage::write_batch(files, true), expected);
    }
    let (_, loaded) = storage::Storage::open(&root.0, &cfg.storage, &[target]).unwrap();
    let handle = store::Store::new(&specs, None, loaded, None);
    let store = handle.lock().unwrap();
    let s = store.get("edge").unwrap();
    assert_eq!(s.m1.len(), 360);
    assert_eq!((s.m5.len(), s.h1.len()), (73, 7));
    assert!(s.m5.iter().take(72).all(|b| b.cycles == 15));
    assert!(s.h1.iter().take(6).all(|b| b.cycles == 180));
    assert_eq!(s.m5.back().unwrap().cycles, 1);
    assert_eq!(s.h1.back().unwrap().cycles, 1);
}

#[test]
fn legacy_r1h_is_quarantined_and_legacy_dir_migrated() {
    let root = TempDir::new();
    let cfg = config(TARGET);
    let specs = cfg.specs().unwrap();
    let legacy_key = storage::legacy_target_key(&specs[0]);
    {
        let _ = storage::Storage::open(&root.0, &cfg.storage, &[("edge".into(), legacy_key)]).unwrap();
    }
    let old_dir = storage_dir(&root.0);
    std::fs::remove_file(old_dir.join("format-v2")).unwrap();
    let hour = probe::cycle_ts() / 3600 * 3600;
    let mut recs = bucket_rec(hour, 180);
    recs.extend(bucket_rec(hour - 60, 3));
    std::fs::write(old_dir.join("r1h").join("0.bin"), recs).unwrap();

    let (_, loaded) = storage::Storage::open_specs(&root.0, &cfg.storage, &specs).unwrap();
    assert!(loaded["edge"].h1.is_empty(), "legacy mixed r1h must not be trusted");
    let new_dir = storage_dir(&root.0);
    assert!(new_dir.join("format-v2").exists());
    assert!(new_dir.join("r1h.legacy").join("0.bin").exists());
    assert!(!old_dir.exists());
}

#[test]
fn shared_legacy_dir_is_not_assigned_to_one_target() {
    let cfg = config(
        r#"
[[target]]
name = "cdn-a"
address = "https://example.test/"
probe = "http"
ip = "192.0.2.1"
[[target]]
name = "cdn-b"
address = "https://example.test/"
probe = "http"
ip = "192.0.2.2"
"#,
    );
    let specs = cfg.specs().unwrap();
    let legacy_key = storage::legacy_target_key(&specs[0]);
    assert_eq!(legacy_key, storage::legacy_target_key(&specs[1]));
    let root = TempDir::new();
    {
        let _ = storage::Storage::open(&root.0, &cfg.storage, &[("cdn-a".into(), legacy_key)]).unwrap();
    }
    let (_, loaded) = storage::Storage::open_specs(&root.0, &cfg.storage, &specs).unwrap();
    assert!(loaded.values().all(|l| l.raw.is_empty() && l.m5.is_empty() && l.h1.is_empty()));
    let dirs = std::fs::read_dir(&root.0)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_dir())
        .count();
    assert_eq!(dirs, 3, "legacy dir stays untouched plus two fresh dirs");
}

#[test]
fn flush_requeues_failed_writes_until_path_recovers() {
    let root = TempDir::new();
    let cfg = config(TARGET);
    let specs = cfg.specs().unwrap();
    let key = storage::target_key(&specs[0]);
    let (mut st, _) = storage::Storage::open(&root.0, &cfg.storage, &[("edge".into(), key)]).unwrap();
    let dir = storage_dir(&root.0);
    std::fs::remove_dir_all(dir.join("raw")).unwrap();
    st.sample("edge", &sample(probe::cycle_ts(), 20));
    assert_eq!(st.flush(false), 0);
    let stats = st.stats();
    assert!(!stats.last_flush_ok);
    assert_eq!(stats.pending_bytes, 0);
    assert_eq!(stats.deferred_bytes, 20);
    assert!(stats.last_flush_error.is_some());
    std::fs::create_dir_all(dir.join("raw")).unwrap();
    assert_eq!(st.flush(false), 20);
    let stats = st.stats();
    assert!(stats.last_flush_ok);
    assert_eq!(stats.deferred_bytes, 0);
    assert!(stats.last_flush_error.is_none());
    assert_eq!(st.flush(false), 0);
    let files: Vec<_> = std::fs::read_dir(dir.join("raw")).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    assert_eq!(std::fs::metadata(files[0].path()).unwrap().len(), 20);
}


#[test]
fn loaded_records_respect_retention_within_a_segment() {
    let root = TempDir::new();
    let cfg = config(&format!(
        "[storage]\nraw_retention = \"1h\"\nr5m_retention = \"1h\"\nr1h_retention = \"1h\"\n{TARGET}"
    ));
    let specs = cfg.specs().unwrap();
    let target = (specs[0].name.clone(), storage::target_key(&specs[0]));
    let now = probe::cycle_ts();
    let old = now.saturating_sub(7200);
    {
        let (disk, loaded) = storage::Storage::open(&root.0, &cfg.storage, &[target.clone()]).unwrap();
        let disk = Arc::new(Mutex::new(disk));
        let handle = store::Store::new(&specs, Some(disk.clone()), loaded, None);
        {
            let mut st = handle.lock().unwrap();
            st.push("edge", sample(old, 19));
            st.push("edge", sample(now, 20));
        }
        let files = disk.lock().unwrap().take_pending();
        let expected: usize = files.iter().map(|(_, b)| b.len()).sum();
        assert_eq!(storage::write_batch(files, true), expected);
    }
    let (_, loaded) = storage::Storage::open(&root.0, &cfg.storage, &[target]).unwrap();
    let l = &loaded["edge"];
    assert!(l.raw.iter().all(|s| s.ts == now), "old raw record should be filtered");
    assert_eq!(l.raw.len(), 1);
    assert!(l.m5.iter().all(|b| b.ts / 300 * 300 >= now - 3600));
    assert!(l.h1.iter().all(|b| b.ts / 3600 * 3600 >= now - 3600));
    assert!(l.m5.iter().all(|b| b.cycles == 1));
    assert!(l.h1.iter().all(|b| b.cycles == 1));
}
