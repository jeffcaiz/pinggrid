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
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::Config;

static SHUTDOWN_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_shutdown_signal(sig: libc::c_int) {
    let fd = SHUTDOWN_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = sig as u8;
        unsafe {
            libc::write(fd, &b as *const u8 as *const libc::c_void, 1);
        }
    }
}

fn setup_shutdown_signal() -> Result<tokio::sync::oneshot::Receiver<()>, String> {
    let mut fds = [0i32; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(format!("pipe: {}", std::io::Error::last_os_error()));
    }
    let (rfd, wfd) = (fds[0], fds[1]);
    let flags = unsafe { libc::fcntl(wfd, libc::F_GETFL) };
    if flags >= 0 {
        unsafe {
            libc::fcntl(wfd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    SHUTDOWN_FD.store(wfd, Ordering::SeqCst);
    let handler_fn: extern "C" fn(libc::c_int) = on_shutdown_signal;
    let handler = handler_fn as usize as libc::sighandler_t;
    for sig in [libc::SIGTERM, libc::SIGINT] {
        let prev = unsafe { libc::signal(sig, handler) };
        if prev == libc::SIG_ERR {
            return Err(format!("signal: {}", std::io::Error::last_os_error()));
        }
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("shutdown-watch".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut b = 0u8;
            loop {
                let n = unsafe { libc::read(rfd, &mut b as *mut u8 as *mut libc::c_void, 1) };
                if n > 0 || n == 0 {
                    break;
                }
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = tx.send(());
        })
        .map_err(|e| format!("spawn shutdown watcher: {e}"))?;
    Ok(rx)
}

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
        eprintln!("pinggrid: warning: no targets configured");
    }
    let fsync = cfg.storage.parsed().map(|p| p.1).unwrap_or(true);
    let (persist, loaded) = match cfg.storage.dir.as_deref() {
        Some(dir) => {
            let (st, loaded) = storage::Storage::open_specs(std::path::Path::new(dir), &cfg.storage, &specs)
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
                    move || loop {
                        std::thread::sleep(interval);
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                        let mut st = st.lock().unwrap();
                        st.flush(fsync);
                        if st.should_sweep(now) {
                            st.sweep(now);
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
    let (alert_tx, alert_status, alert_delivery) = match alerts::start(&specs, &cfg, ca.clone()).unwrap_or_else(|e| {
        eprintln!("pinggrid: {e}");
        std::process::exit(2);
    }) {
        Some(h) => (Some(h.tx), h.status, Some(h.delivery)),
        None => (None, Arc::new(Mutex::new(HashMap::new())), None),
    };
    let persist_for_shutdown = persist.clone();
    let shared = store::Store::new(&specs, persist, loaded, alert_tx);
    if let Some(delivery) = alert_delivery {
        shared.lock().unwrap().set_alert_delivery(delivery);
    }
    let app = Arc::new(api::App { cfg: cfg.clone(), store: shared.clone(), alerts: alert_status });
    let shutdown_rx = match setup_shutdown_signal() {
        Ok(rx) => Some(rx),
        Err(e) => {
            eprintln!("pinggrid: warning: cannot install shutdown handler: {e}");
            None
        }
    };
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
            let mut serve = Box::pin(api::serve(listener, app));
            let mut stop = Box::pin(async move {
                match shutdown_rx {
                    Some(rx) => { let _ = rx.await; }
                    None => std::future::pending::<()>().await,
                }
            });
            std::future::poll_fn(|cx| {
                use std::future::Future;
                if serve.as_mut().poll(cx).is_ready() {
                    return std::task::Poll::Ready(());
                }
                if stop.as_mut().poll(cx).is_ready() {
                    eprintln!("pinggrid: shutting down");
                    return std::task::Poll::Ready(());
                }
                std::task::Poll::Pending
            })
            .await;
        });
    if let Some(st) = persist_for_shutdown {
        st.lock().unwrap().flush(fsync);
    }
}
