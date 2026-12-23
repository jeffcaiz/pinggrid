use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default = "default_listen")]
    pub listen: String,
    pub token: Option<String>,
    #[serde(default)]
    pub ca_file: Option<String>,
    #[serde(default)]
    pub ui_dir: Option<String>,
    #[serde(default)]
    pub cors_origin: Option<String>,
    #[serde(default)]
    pub probe: ProbeDefaults,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub alert: AlertConfig,
    #[serde(default)]
    pub target: Vec<Target>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct AlertConfig {
    pub webhook: Option<String>,
    pub timeout: Option<String>,
    pub egress: Option<Egress>,
    pub loss_pct: Option<f32>,
    pub median_ms: Option<f32>,
    pub for_cycles: Option<u32>,
    pub recover_cycles: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct TargetAlert {
    pub enabled: Option<bool>,
    pub loss_pct: Option<f32>,
    pub median_ms: Option<f32>,
    pub for_cycles: Option<u32>,
    pub recover_cycles: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct AlertRule {
    pub loss_pct: Option<f32>,
    pub median_ms: Option<f32>,
    pub for_cycles: u32,
    pub recover_cycles: u32,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct StorageConfig {
    pub dir: Option<String>,
    pub flush_interval: Option<String>,
    pub fsync: Option<bool>,
    pub raw_retention: Option<String>,
    pub r5m_retention: Option<String>,
    pub r1h_retention: Option<String>,
}

impl StorageConfig {
    pub fn parsed(&self) -> Result<(Duration, bool, Duration, Duration, Duration), String> {
        let flush = parse_dur(self.flush_interval.as_deref().unwrap_or("1m"))?;
        if flush.is_zero() {
            return Err("storage.flush_interval must be > 0".into());
        }
        Ok((
            flush,
            self.fsync.unwrap_or(true),
            parse_dur(self.raw_retention.as_deref().unwrap_or("6h"))?,
            parse_dur(self.r5m_retention.as_deref().unwrap_or("7d"))?,
            parse_dur(self.r1h_retention.as_deref().unwrap_or("90d"))?,
        ))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ProbeDefaults {
    pub interval: String,
    pub count: u16,
    pub timeout: String,
    pub min_gap: String,
}

impl Default for ProbeDefaults {
    fn default() -> Self {
        Self {
            interval: "20s".into(),
            count: 20,
            timeout: "2s".into(),
            min_gap: "20ms".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Target {
    pub name: String,
    #[serde(default)]
    pub group: Option<String>,
    pub address: String,
    pub probe: ProbeKind,
    pub interval: Option<String>,
    pub count: Option<u16>,
    pub timeout: Option<String>,
    pub min_gap: Option<String>,
    pub insecure: Option<bool>,
    pub ip: Option<String>,
    pub doh: Option<String>,
    pub method: Option<HttpMethod>,
    pub expect_status: Option<String>,
    pub follow_redirects: Option<bool>,
    pub user_agent: Option<String>,
    pub headers: Option<BTreeMap<String, String>>,
    pub alert: Option<TargetAlert>,
    pub egress: Option<Egress>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProbeKind {
    Icmp,
    Tcp,
    Http,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum HttpMethod {
    #[default]
    Get,
    Head,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Head => "HEAD",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMatcher {
    ranges: Vec<(u16, u16)>,
}

impl StatusMatcher {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut ranges = Vec::new();
        for part in s.split(',') {
            let part = part.trim();
            if part.is_empty() {
                return Err(format!("empty item in expect_status {s:?}"));
            }
            let (a, b) = match part.split_once('-') {
                Some((a, b)) => {
                    if b.contains('-') {
                        return Err(format!("bad expect_status range {part:?}"));
                    }
                    (a.trim(), b.trim())
                }
                None => (part, part),
            };
            let a: u16 = a.parse().map_err(|_| format!("bad expect_status value {part:?}"))?;
            let b: u16 = b.parse().map_err(|_| format!("bad expect_status value {part:?}"))?;
            if !(100..=599).contains(&a) || !(100..=599).contains(&b) || a > b {
                return Err(format!("expect_status range must be within 100-599: {part:?}"));
            }
            ranges.push((a, b));
        }
        ranges.sort_unstable();
        let mut merged: Vec<(u16, u16)> = Vec::new();
        for (a, b) in ranges {
            if let Some(last) = merged.last_mut() {
                if a <= last.1.saturating_add(1) {
                    last.1 = last.1.max(b);
                    continue;
                }
            }
            merged.push((a, b));
        }
        Ok(Self { ranges: merged })
    }

    pub fn matches(&self, code: u16) -> bool {
        self.ranges.iter().any(|&(a, b)| code >= a && code <= b)
    }
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn valid_header_value(value: &str) -> bool {
    value.len() <= 1024 && value.bytes().all(|b| (0x20..=0x7e).contains(&b) || b == b'\t')
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct Egress {
    pub device: Option<String>,
    pub mark: Option<u32>,
    pub dscp: Option<u8>,
    pub tos: Option<u8>,
    pub source: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TargetSpec {
    pub name: String,
    pub group: String,
    pub address: String,
    pub probe: ProbeKind,
    pub interval: Duration,
    pub count: u16,
    pub timeout: Duration,
    pub min_gap: Duration,
    pub insecure: bool,
    pub ip: Option<IpAddr>,
    pub doh: Option<String>,
    pub method: HttpMethod,
    pub expect_status: Option<StatusMatcher>,
    pub follow_redirects: bool,
    pub user_agent: String,
    pub headers: Vec<(String, String)>,
    pub alert: Option<AlertRule>,
    pub egress: Egress,
}

impl TargetSpec {
    pub fn spread(&self) -> Duration {
        self.interval / self.count.max(1) as u32
    }
}

fn check_threshold(name: &str, loss_pct: Option<f32>, median_ms: Option<f32>) -> Result<(), String> {
    if let Some(v) = loss_pct {
        if !v.is_finite() || v <= 0.0 || v > 100.0 {
            return Err(format!("{name}: alert loss_pct must be in (0, 100]"));
        }
    }
    if let Some(v) = median_ms {
        if !v.is_finite() || v <= 0.0 {
            return Err(format!("{name}: alert median_ms must be > 0"));
        }
    }
    Ok(())
}

impl Config {
    pub fn ui_dir(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(self.ui_dir.as_deref().unwrap_or("/usr/share/pinggrid/ui"))
    }

    pub fn specs(&self) -> Result<Vec<TargetSpec>, String> {
        if let Some(w) = &self.alert.webhook {
            if !(w.starts_with("http://") || w.starts_with("https://")) {
                return Err("alert.webhook must be an http:// or https:// URL".into());
            }
            if w.chars().any(|c| c.is_control() || c.is_whitespace()) || w.len() > 2048 {
                return Err("alert.webhook contains whitespace/control characters or is too long".into());
            }
        }
        if let Some(t) = &self.alert.timeout {
            let d = parse_dur(t).map_err(|e| format!("alert.timeout: {e}"))?;
            if d.is_zero() {
                return Err("alert.timeout must be > 0".into());
            }
        }
        if let Some(o) = &self.cors_origin {
            if o != "*" && !(o.starts_with("http://") || o.starts_with("https://")) {
                return Err("cors_origin must be \"*\" or an http(s):// origin".into());
            }
            if o.chars().any(|c| c.is_control() || c.is_whitespace()) || o.len() > 512 {
                return Err("cors_origin contains whitespace/control characters or is too long".into());
            }
        }
        check_threshold("alert", self.alert.loss_pct, self.alert.median_ms)?;
        let mut out = Vec::new();
        for t in &self.target {
            let interval = parse_dur(t.interval.as_deref().unwrap_or(&self.probe.interval))?;
            let count = t.count.unwrap_or(self.probe.count);
            let timeout = parse_dur(t.timeout.as_deref().unwrap_or(&self.probe.timeout))?;
            let min_gap = parse_dur(t.min_gap.as_deref().unwrap_or(&self.probe.min_gap))?;
            if t.name.is_empty() || t.address.is_empty() {
                return Err("target needs name and address".into());
            }
            if t.name.chars().any(|c| c.is_control()) || t.name.len() > 128 {
                return Err("target name contains control characters or is too long".into());
            }
            if out.iter().any(|s: &TargetSpec| s.name == t.name) {
                return Err(format!("duplicate target name {}", t.name));
            }
            if t.address.len() > 1024 || t.address.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(format!("target {}: address contains whitespace/control characters or is too long", t.name));
            }
            if t.probe == ProbeKind::Tcp && !t.address.contains(':') {
                return Err(format!("target {}: tcp address must be host:port", t.name));
            }
            if interval.is_zero() {
                return Err(format!("target {}: interval must be > 0", t.name));
            }
            if t.probe == ProbeKind::Icmp && interval.as_secs() < 1 {
                return Err(format!("target {}: icmp interval must be at least 1s", t.name));
            }
            if timeout.is_zero() {
                return Err(format!("target {}: timeout must be > 0", t.name));
            }
            if let Some(e) = &t.egress {
                if let Some(d) = e.dscp {
                    if d > 63 {
                        return Err(format!("target {}: egress.dscp must be 0-63", t.name));
                    }
                }
                if let Some(src) = &e.source {
                    src.parse::<IpAddr>().map_err(|_| format!("target {}: bad egress.source {src:?}", t.name))?;
                }
            }
            if t.ip.is_some() && t.doh.is_some() {
                return Err(format!("target {}: ip and doh are mutually exclusive", t.name));
            }
            let ip = match &t.ip {
                Some(s) => Some(s.parse::<IpAddr>().map_err(|_| format!("target {}: bad ip {s:?}", t.name))?),
                None => None,
            };
            if let Some(d) = &t.doh {
                if !d.starts_with("https://") {
                    return Err(format!("target {}: doh must be an https:// URL", t.name));
                }
                if d.chars().any(|c| c.is_control() || c.is_whitespace()) || d.len() > 2048 {
                    return Err(format!("target {}: doh URL contains whitespace/control characters or is too long", t.name));
                }
            }
            let ta = t.alert.as_ref();
            let enabled = ta.and_then(|a| a.enabled).unwrap_or(true);
            let loss_pct = ta.and_then(|a| a.loss_pct).or(self.alert.loss_pct);
            let median_ms = ta.and_then(|a| a.median_ms).or(self.alert.median_ms);
            check_threshold(&format!("target {}", t.name), ta.and_then(|a| a.loss_pct), ta.and_then(|a| a.median_ms))?;
            check_threshold(&format!("target {}", t.name), loss_pct, median_ms)?;
            let for_cycles = ta.and_then(|a| a.for_cycles).or(self.alert.for_cycles).unwrap_or(3).max(1);
            let recover_cycles = ta.and_then(|a| a.recover_cycles).or(self.alert.recover_cycles).unwrap_or(3).max(1);
            let method = t.method.unwrap_or_default();
            let expect_status = match &t.expect_status {
                Some(s) => Some(
                    StatusMatcher::parse(s)
                        .map_err(|e| format!("target {}: {e}", t.name))?,
                ),
                None => None,
            };
            let follow_redirects = t.follow_redirects.unwrap_or(false);
            let user_agent = t.user_agent.clone().unwrap_or_else(|| "pinggrid".into());
            if user_agent.is_empty()
                || user_agent.len() > 512
                || !user_agent.bytes().all(|b| (0x20..=0x7e).contains(&b))
            {
                return Err(format!(
                    "target {}: user_agent must be non-empty printable ASCII (<= 512 bytes)",
                    t.name
                ));
            }
            let mut headers = Vec::new();
            if let Some(map) = &t.headers {
                if map.len() > 16 {
                    return Err(format!("target {}: too many HTTP headers (max 16)", t.name));
                }
                for (name, value) in map {
                    if !valid_header_name(name) {
                        return Err(format!("target {}: invalid HTTP header name {name:?}", t.name));
                    }
                    let lower = name.to_ascii_lowercase();
                    if matches!(
                        lower.as_str(),
                        "host" | "connection" | "content-length" | "transfer-encoding" | "user-agent"
                    ) {
                        return Err(format!(
                            "target {}: HTTP header {name:?} is managed by PingGrid",
                            t.name
                        ));
                    }
                    if !valid_header_value(value) {
                        return Err(format!(
                            "target {}: invalid value for HTTP header {name:?}",
                            t.name
                        ));
                    }
                    headers.push((name.clone(), value.clone()));
                }
            }
            let alert = if enabled && (loss_pct.is_some() || median_ms.is_some()) {
                Some(AlertRule { loss_pct, median_ms, for_cycles, recover_cycles })
            } else {
                None
            };
            out.push(TargetSpec {
                name: t.name.clone(),
                group: t.group.clone().unwrap_or_else(|| "default".into()),
                address: t.address.clone(),
                probe: t.probe,
                interval,
                count: count.max(1),
                timeout,
                min_gap,
                insecure: t.insecure.unwrap_or(false),
                ip,
                doh: t.doh.clone(),
                method,
                expect_status,
                follow_redirects,
                user_agent,
                headers,
                alert,
                egress: t.egress.clone().unwrap_or_default(),
            });
        }
        Ok(out)
    }
}

pub fn parse_dur(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len()));
    let n: f64 = num.trim().parse().map_err(|_| format!("bad duration {s:?}"))?;
    let mult = match unit.trim() {
        "ms" => 0.001,
        "s" | "" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => return Err(format!("bad duration unit in {s:?}")),
    };
    let secs = n * mult;
    if !secs.is_finite() || secs < 0.0 || secs > 1.0e9 {
        return Err(format!("duration out of range {s:?}"));
    }
    Ok(Duration::from_secs_f64(secs))
}

fn default_listen() -> String {
    "127.0.0.1:8080".into()
}
