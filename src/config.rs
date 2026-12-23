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
    pub probe: ProbeDefaults,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub target: Vec<Target>,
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
        Ok((
            parse_dur(self.flush_interval.as_deref().unwrap_or("1m"))?,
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
    pub egress: Option<Egress>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ProbeKind {
    Icmp,
    Tcp,
    Http,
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
    pub egress: Egress,
}

impl TargetSpec {
    pub fn spread(&self) -> Duration {
        self.interval / self.count.max(1) as u32
    }
}

impl Config {
    pub fn specs(&self) -> Result<Vec<TargetSpec>, String> {
        let mut out = Vec::new();
        for t in &self.target {
            let interval = parse_dur(t.interval.as_deref().unwrap_or(&self.probe.interval))?;
            let count = t.count.unwrap_or(self.probe.count);
            let timeout = parse_dur(t.timeout.as_deref().unwrap_or(&self.probe.timeout))?;
            let min_gap = parse_dur(t.min_gap.as_deref().unwrap_or(&self.probe.min_gap))?;
            if t.name.is_empty() || t.address.is_empty() {
                return Err("target needs name and address".into());
            }
            if t.probe == ProbeKind::Tcp && !t.address.contains(':') {
                return Err(format!("target {}: tcp address must be host:port", t.name));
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
            }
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
    Ok(Duration::from_secs_f64(n * mult))
}

fn default_listen() -> String {
    "127.0.0.1:8080".into()
}
