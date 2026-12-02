use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Protocol {
    Vless,
    Vmess,
    Trojan,
    Shadowsocks,
    Socks5,
    Http,
}

impl Protocol {
    pub fn label(&self) -> &'static str {
        match self {
            Protocol::Vless => "VLESS",
            Protocol::Vmess => "VMESS",
            Protocol::Trojan => "TROJAN",
            Protocol::Shadowsocks => "SS",
            Protocol::Socks5 => "SOCKS5",
            Protocol::Http => "HTTP",
        }
    }
}

impl std::fmt::Display for Protocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub server: String,
    pub port: u16,
    pub secret: String, // uuid, password, or key
    pub cipher: Option<String>, // For shadowsocks

    pub network: String, // tcp, ws, grpc, splithttp, h2
    pub path: Option<String>,
    pub host: Option<String>,
    pub service_name: Option<String>,

    pub security: String, // none, tls, reality
    pub sni: Option<String>,
    pub alpn: Option<Vec<String>>,
    pub fingerprint: Option<String>,
    pub pbk: Option<String>, // Reality public key
    pub sid: Option<String>, // Reality short id
    pub spider_x: Option<String>,
    pub flow: Option<String>, // xtls-rprx-vision

    pub raw_link: String,
    pub subscription_id: Option<String>, // None for manual/single configs
    pub ping_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub updated_at: u64,
    pub node_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SubscriptionUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionUsage {
    pub used_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub expiry: Option<SubscriptionExpiry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionExpiry {
    Unlimited,
    At { unix: u64, first_seen_at: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub direct_domains: Vec<String>,
    #[serde(default)]
    pub direct_ips: Vec<String>,
    #[serde(default)]
    pub block_domains: Vec<String>,
    #[serde(default)]
    pub block_ips: Vec<String>,
    #[serde(default)]
    pub proxy_domains: Vec<String>,
    #[serde(default)]
    pub proxy_ips: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct InboundConfig {
    pub socks_port: u16,
    pub http_port: u16,
    pub listen: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TunConfig {
    pub enabled: bool,
    pub name: String,
    pub mtu: u32,
    pub auto_route: bool,
    pub stack: String, // "system" or "gvisor"
}

impl Default for TunConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            name: "xrs-tun".to_string(),
            mtu: 1500,
            auto_route: true,
            stack: "system".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub domain_strategy: String, // "IPIfNonMatch", "AsIs"
    pub rules: Vec<RouteRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DnsConfig {
    pub remote: String,
    pub direct: String,
}

impl Default for DnsConfig {
    fn default() -> Self {
        Self {
            remote: "https://1.1.1.1/dns-query".to_string(),
            direct: "1.1.1.1".to_string(),
        }
    }
}

impl DnsConfig {
    pub fn validate(&self) -> Result<(), String> {
        validate_dns_address(&self.remote).map_err(|e| format!("Remote DNS: {e}"))?;
        validate_dns_address(&self.direct).map_err(|e| format!("Direct DNS: {e}"))
    }
}

/// Check address syntax here; transport-specific validation belongs to Xray.
pub fn validate_dns_address(address: &str) -> Result<(), String> {
    if address.is_empty() || address.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("address must not be empty or contain whitespace".to_string());
    }
    if address == "localhost" || address.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    if let Some(uri) = crate::uri::Uri::parse(address)
        && matches!(uri.scheme.as_str(), "udp" | "tcp" | "https" | "quic" | "h3" | "tls" | "tcp+local" | "https+local")
    {
        return Ok(());
    }
    Err("expected localhost, an IP, or a supported DNS URI (udp, tcp, https, quic, h3, tls, tcp+local, https+local)".to_string())
}

/// Every section falls back to its default when missing so configs written by
/// older or newer versions still load instead of being reset.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub inbounds: InboundConfig,
    pub tun: TunConfig,
    pub routing: RoutingConfig,
    pub dns: DnsConfig,
    pub active_node_id: Option<String>,
    pub subscriptions: Vec<Subscription>,
    pub nodes: Vec<ProxyNode>,
}

impl Default for InboundConfig {
    fn default() -> Self {
        Self {
            socks_port: 10808,
            http_port: 10809,
            listen: "127.0.0.1".to_string(),
        }
    }
}

impl Default for RoutingConfig {
    fn default() -> Self {
        // Rules here may only reference geo codes that exist in the OFFICIAL
        // geoip/geosite.dat shipped with the Xray release: a missing code is
        // a fatal startup error. The chocolate4u Iran preset (geosite:ir,
        // malware, phishing, ...) is opt-in via `xrs route setup-iran`,
        // which installs its own dat files.
        Self {
            domain_strategy: "IPIfNonMatch".to_string(),
            rules: vec![RouteRule {
                id: "adblock".to_string(),
                name: "AdBlock".to_string(),
                enabled: true,
                description: "Blocks advertising and tracking domains".to_string(),
                direct_domains: Vec::new(),
                direct_ips: Vec::new(),
                block_domains: vec!["geosite:category-ads-all".to_string()],
                block_ips: Vec::new(),
                proxy_domains: Vec::new(),
                proxy_ips: Vec::new(),
            }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dns_uses_defaults_and_partial_dns_keeps_other_default() {
        let cfg: AppConfig = serde_json::from_str("{}").expect("config");
        assert_eq!(cfg.dns.remote, "https://1.1.1.1/dns-query");
        assert_eq!(cfg.dns.direct, "1.1.1.1");
        let cfg: AppConfig = serde_json::from_str(r#"{"dns":{"direct":"8.8.8.8"}}"#).expect("config");
        assert_eq!(cfg.dns.remote, DnsConfig::default().remote);
        assert_eq!(cfg.dns.direct, "8.8.8.8");
    }

    #[test]
    fn dns_address_validation() {
        for addr in ["localhost", "1.1.1.1", "2001:4860:4860::8888", "udp://1.1.1.1:53",
            "tcp://[::1]:53", "https://dns.example/dns-query", "quic://dns.example",
            "h3://dns.example/dns-query", "tls://dns.example:853",
            "tcp+local://1.1.1.1", "https+local://1.1.1.1/dns-query"] {
            assert!(validate_dns_address(addr).is_ok(), "{addr}");
        }
        for addr in ["", " ", " 1.1.1.1", "1.1.1.1\n", "https://dns .example/dns-query",
            "dns.example", "ftp://dns.example", "udp://", "tcp://1.1.1.1:bad"] {
            assert!(validate_dns_address(addr).is_err(), "{addr:?}");
        }
    }

    /// Xray aborts at startup when a rule references a geo code missing from
    /// the dat files, and fresh installs only get the official geoip/geosite
    /// bundled with the Xray release. Defaults must stay within that set.
    #[test]
    fn default_rules_load_with_official_geodata_and_iran_is_opt_in() {
        let cfg = RoutingConfig::default();
        assert!(cfg.rules.iter().all(|r| r.id != "iran_bypass"));
        let official_domains = ["geosite:category-ads-all"];
        let official_ips = ["geoip:private"];
        for rule in &cfg.rules {
            for d in rule.direct_domains.iter().chain(&rule.block_domains) {
                assert!(
                    !d.starts_with("geosite:") || official_domains.contains(&d.as_str()),
                    "geosite code absent from official geosite.dat: {d}"
                );
            }
            for ip in rule.direct_ips.iter().chain(&rule.block_ips) {
                assert!(
                    !ip.starts_with("geoip:") || official_ips.contains(&ip.as_str()),
                    "geoip code absent from official geoip.dat: {ip}"
                );
            }
        }
    }
}
