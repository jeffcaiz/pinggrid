// PingGrid is a binary crate. Compile its actual modules in the test crate
// without making daemon internals public or starting main().
#![allow(dead_code)]
#[path = "../src/alerts.rs"]
mod alerts;
#[path = "../src/api.rs"]
mod api;
#[path = "../src/config.rs"]
mod config;
#[path = "../src/doh.rs"]
mod doh;
#[path = "../src/egress.rs"]
mod egress;
#[path = "../src/log.rs"]
mod log;
#[path = "../src/probe/mod.rs"]
mod probe;
#[path = "../src/storage.rs"]
mod storage;
#[path = "../src/store.rs"]
mod store;
#[path = "../src/tls.rs"]
mod tls;

#[path = "core/persistence.rs"]
mod persistence;
#[path = "core/services.rs"]
mod services;

use config::Config;
use store::Sample;

fn config(text: &str) -> Config {
    soml::from_str(text).expect("valid TOML fixture")
}

fn sample(ts: u64, recv: u16) -> Sample {
    let median = if recv == 0 { 0 } else { 1200 };
    Sample {
        ts,
        sent: 20,
        recv,
        min: median,
        max: median,
        median,
    }
}

#[test]
fn example_config_is_usable() {
    let cfg = config(include_str!("../config.example.toml"));
    assert!(!cfg.specs().unwrap().is_empty());
    cfg.storage.parsed().unwrap();
}

const TARGET: &str = r#"
[[target]]
name = "edge"
address = "example.test"
probe = "icmp"
"#;

#[test]
fn duplicate_names_rejected() {
    assert!(config(&TARGET.repeat(2)).specs().is_err());
}

#[test]
fn pin_and_doh_are_mutually_exclusive() {
    let cfg = config(&format!(
        "{TARGET}ip = \"192.0.2.1\"\ndoh = \"https://192.0.2.2/dns-query\""
    ));
    assert!(cfg.specs().is_err());
}

#[test]
fn target_inherits_and_overrides_alert_settings() {
    let cfg = config(&format!(
        "[alert]\nloss_pct = 50\nfor_cycles = 4\n{TARGET}[target.alert]\nloss_pct = 25"
    ));
    let specs = cfg.specs().unwrap();
    let rule = specs[0].alert.as_ref().unwrap();
    assert_eq!(rule.loss_pct, Some(25.0));
    assert_eq!(rule.for_cycles, 4);
}

#[test]
fn zero_flush_interval_rejected() {
    let cfg = config("[storage]\ndir = '/tmp'\nflush_interval = '0s'");
    assert!(
        cfg.storage.parsed().is_err(),
        "zero sleep would spin the flush thread"
    );
}

#[test]
fn probe_statistics_exclude_lost_packets() {
    assert_eq!(
        probe::finish(&[0, 100, 500, 0, 200, 400]),
        (4, 100, 500, 300)
    );
    assert_eq!(probe::finish(&[500, 100, 200]), (3, 100, 500, 200));
    assert_eq!(probe::finish(&[0, 0]), (0, 0, 0, 0));
}

#[test]
fn loss_is_weighted_by_packets_sent() {
    let specs = config(TARGET).specs().unwrap();
    let handle = store::Store::new(&specs, None, Default::default(), None);
    let mut store = handle.lock().unwrap();
    store.push("edge", sample(60, 20));
    store.push(
        "edge",
        Sample {
            sent: 5,
            ..sample(80, 0)
        },
    );
    let bucket = store.get("edge").unwrap().m1[0];
    assert!((bucket.loss() - 0.2).abs() < 1e-6);
    assert_eq!(bucket.median(), 1200);
}


#[test]
fn http_options_parse_and_validate() {
    let cfg = config(
        r#"
[[target]]
name = "web"
address = "http://example.test/check"
probe = "http"
method = "head"
expect_status = "200-299,404"
follow_redirects = true
user_agent = "probe-test/1"
[target.headers]
Accept = "application/json"
"X-Test" = "yes"
"#,
    );
    let specs = cfg.specs().unwrap();
    let s = &specs[0];
    assert_eq!(s.method, config::HttpMethod::Head);
    let m = s.expect_status.as_ref().unwrap();
    assert!(m.matches(204));
    assert!(m.matches(404));
    assert!(!m.matches(500));
    assert!(s.follow_redirects);
    assert_eq!(s.user_agent, "probe-test/1");
    assert_eq!(
        s.headers,
        vec![
            ("Accept".to_string(), "application/json".to_string()),
            ("X-Test".to_string(), "yes".to_string()),
        ]
    );

    let http_target = TARGET.replace("probe = \"icmp\"", "probe = \"http\"");
    let bad_status = config(&format!("{http_target}expect_status = \"99-200\""));
    assert!(bad_status.specs().is_err());
    let managed = config(&format!("{http_target}[target.headers]\nHost = \"evil\""));
    assert!(managed.specs().is_err());
    let bad_value = config(&format!("{http_target}[target.headers]\nX-Test = \"a\\r\\nb\""));
    assert!(bad_value.specs().is_err());
    let bad_ua = config(&format!("{http_target}user_agent = \"bad\\r\\nfile\""));
    assert!(bad_ua.specs().is_err());
}
