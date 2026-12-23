mod alerts;
mod api;
mod config;
mod doh;
mod egress;
mod log;
mod probe;
mod storage;
mod tls;
mod store;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use config::Config;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "config.toml".into());
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        eprintln!("pinggrid: cannot read {path}: {e}");
        std::process::exit(2);
    });
    let cfg: Config = soml::from_str(&text).unwrap_or_else(|e| {
        eprintln!("pinggrid: bad config {path}: {e}");
        std::process::exit(2);
    });
    let specs = cfg.specs().unwrap_or_else(|e| {
        eprintln!("pinggrid: {e}");
        std::process::exit(2);
    });
    if specs.is_empty() {
        eprintln!("pinggrid: no targets configured");
        std::process::exit(2);
    }
    let (persist, loaded) = match cfg.storage.dir.as_deref() {
        Some(dir) => {
            let targets: Vec<(String, String)> = specs.iter().map(|s| (s.name.clone(), storage::target_key(s))).collect();
            let (st, loaded) = storage::Storage::open(std::path::Path::new(dir), &cfg.storage, &targets)
                .unwrap_or_else(|e| {
                    eprintln!("pinggrid: {e}");
                    std::process::exit(2);
                });
            let interval = st.flush_interval();
            let st = std::sync::Arc::new(std::sync::Mutex::new(st));
            std::thread::Builder::new()
                .name("storage-flush".into())
                .spawn({
                    let st = st.clone();
                    let fsync = cfg.storage.parsed().map(|p| p.1).unwrap_or(true);
                    move || loop {
                        std::thread::sleep(interval);
                        let files = st.lock().unwrap().take_pending();
                        storage::write_batch(files, fsync);
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                        if st.lock().unwrap().should_sweep(now) {
                            st.lock().unwrap().sweep(now);
                        }
                    }
                })
                .expect("spawn storage flush thread");
            (Some(st), loaded)
        }
        None => (None, Default::default()),
    };
    let ca_path = cfg.ca_file.clone().unwrap_or_else(|| "/etc/ssl/certs/ca-certificates.crt".into());
    let ca = match std::fs::read(&ca_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("pinggrid: warning: cannot read CA file {ca_path}: {e}");
            Vec::new()
        }
    };
    let ca = Arc::new(ca);
    let (alert_tx, alert_status) = match alerts::start(&specs, &cfg, ca.clone()).unwrap_or_else(|e| {
        eprintln!("pinggrid: {e}");
        std::process::exit(2);
    }) {
        Some(h) => (Some(h.tx), h.status),
        None => (None, Arc::new(Mutex::new(HashMap::new()))),
    };
    let shared = store::Store::new(&specs, persist, loaded, alert_tx);
    let app = Arc::new(api::App { cfg: cfg.clone(), store: shared.clone(), alerts: alert_status });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            probe::spawn_all(specs, shared.clone(), ca);
            let listener = tokio::net::TcpListener::bind(&cfg.listen).await.unwrap_or_else(|e| {
                eprintln!("pinggrid: cannot listen on {}: {e}", cfg.listen);
                std::process::exit(2);
            });
            eprintln!("pinggrid: listening on {}", cfg.listen);
            api::serve(listener, app).await;
        });
}
