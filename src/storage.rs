use crate::model::{AppConfig, ProxyNode, RouteRule, Subscription, SubscriptionExpiry, SubscriptionUsage};
use crate::parser::{parse_link, parse_subscription_text};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn get_config_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| migrated_dir(".config/xrs", ".config/omaxray")).clone()
}

pub fn get_data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| migrated_dir(".local/share/xrs", ".local/share/omaxray")).clone()
}

/// User-writable state (XDG_STATE_HOME or ~/.local/state). Holds fingerprints
/// of root-installed state — e.g. the TUN sudoers rule — so checks that
/// cannot read /etc as an unprivileged process still converge.
pub fn get_state_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        match std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
            Some(state_home) => PathBuf::from(state_home).join("xrs"),
            None => std::env::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".local/state/xrs"),
        }
    })
    .clone()
}

/// Resolved once per process: the TUI asks for these paths several times a
/// second, and the legacy-name migration only matters on first use.
fn migrated_dir(new: &str, old: &str) -> PathBuf {
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let new_dir = home.join(new);
    let old_dir = home.join(old);
    if !new_dir.exists() && old_dir.exists() {
        let _ = fs::rename(&old_dir, &new_dir);
    }
    new_dir
}

pub fn ensure_directories() -> std::io::Result<()> {
    fs::create_dir_all(get_config_dir())?;
    fs::create_dir_all(get_data_dir())?;

    // Earlier releases shipped a sample that blocked ads unconditionally,
    // overriding the AdBlock toggle; replace it only if the user never edited it.
    // Runs on every command, so the JSON comparison is skipped unless the
    // file still carries the legacy sample's wording.
    let routes_file = get_config_dir().join("routes.json");
    let needs_sample = match fs::read_to_string(&routes_file) {
        Ok(c) => {
            c.contains("OmaXray")
                && serde_json::from_str::<serde_json::Value>(&c).is_ok_and(|v| v == legacy_sample_routes())
        }
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if needs_sample
        && let Ok(content) = serde_json::to_string_pretty(&sample_routes())
    {
        let _ = fs::write(&routes_file, content);
    }

    Ok(())
}

fn sample_routes() -> serde_json::Value {
    serde_json::json!({
        "description": "Custom routing rules for xrs. Rules here are prepended to Xray routing. Ad blocking is controlled by the AdBlock rule in the TUI.",
        "direct": {
            "domains": ["domain:local", "domain:internal"],
            "ips": ["geoip:private"]
        },
        "proxy": { "domains": [], "ips": [] },
        "block": { "domains": [], "ips": [] }
    })
}

fn legacy_sample_routes() -> serde_json::Value {
    serde_json::json!({
        "description": "Custom routing rules for OmaXray. Rules here are prepended to Xray routing.",
        "direct": {
            "domains": ["domain:local", "domain:internal"],
            "ips": ["geoip:private"]
        },
        "proxy": { "domains": [], "ips": [] },
        "block": { "domains": ["geosite:category-ads-all"], "ips": [] }
    })
}

pub fn load_config() -> AppConfig {
    let config_file = get_config_dir().join("config.json");
    let Ok(content) = fs::read_to_string(&config_file) else {
        return AppConfig::default();
    };
    match serde_json::from_str::<AppConfig>(&content) {
        Ok(cfg) => cfg,
        Err(e) => {
            // The next save would replace the unreadable file with defaults,
            // wiping every server and subscription, so keep a copy first.
            let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let backup = config_file.with_extension(format!("json.broken-{ts}"));
            let _ = fs::copy(&config_file, &backup);
            log::error!("Config {} is unreadable ({e}); saved a copy to {}", config_file.display(), backup.display());
            AppConfig::default()
        }
    }
}

/// Writes atomically (temp file + rename) so a crash or a concurrent reader
/// never sees a truncated file. The config holds proxy credentials, so it is
/// only readable by the owner.
pub fn save_config(cfg: &AppConfig) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    ensure_directories()?;
    let config_file = get_config_dir().join("config.json");
    let tmp = config_file.with_extension(format!("json.tmp-{}", std::process::id()));
    let content = serde_json::to_string_pretty(cfg)?;
    let write = || -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &config_file)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

pub fn add_single_node(cfg: &mut AppConfig, link: &str) -> Result<ProxyNode, String> {
    let node = parse_link(link, None).ok_or_else(|| "Failed to parse proxy link. Ensure it is a valid vless://, vmess://, trojan://, or ss:// URI.".to_string())?;

    cfg.nodes.retain(|n| n.id != node.id && n.raw_link != node.raw_link);
    cfg.nodes.push(node.clone());

    if cfg.active_node_id.is_none() {
        cfg.active_node_id = Some(node.id.clone());
    }

    save_config(cfg).map_err(|e| e.to_string())?;
    Ok(node)
}

pub fn add_subscription(cfg: &mut AppConfig, url: &str, name_opt: Option<&str>) -> Result<Subscription, String> {
    if cfg.subscriptions.iter().any(|s| s.url.trim() == url.trim()) {
        return Err("This subscription URL is already added. Use update to refresh it.".to_string());
    }
    let id = format!("{:x}", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis());
    let name = name_opt.unwrap_or("Subscription").to_string();

    let (body, usage) = fetch_subscription(url, None)?;
    let parsed_nodes = parse_subscription_text(&body, &id);
    let count = parsed_nodes.len();

    let sub = Subscription {
        id: id.clone(),
        name,
        url: url.to_string(),
        updated_at: SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
        node_count: count,
        usage,
    };

    cfg.subscriptions.push(sub.clone());
    cfg.nodes.extend(parsed_nodes);

    if cfg.active_node_id.is_none() && !cfg.nodes.is_empty() {
        cfg.active_node_id = Some(cfg.nodes[0].id.clone());
    }

    save_config(cfg).map_err(|e| e.to_string())?;
    Ok(sub)
}

pub fn update_all_subscriptions(cfg: &mut AppConfig) -> Vec<(String, Result<usize, String>)> {
    let mut results = Vec::new();
    let previous_active = cfg
        .active_node_id
        .as_ref()
        .and_then(|id| cfg.nodes.iter().find(|n| &n.id == id))
        .cloned();
    let old_pings: HashMap<String, u64> = cfg
        .nodes
        .iter()
        .filter_map(|n| n.ping_ms.map(|p| (n.raw_link.clone(), p)))
        .collect();

    for sub in &mut cfg.subscriptions {
        let previous_expiry = sub.usage.as_ref().and_then(|usage| usage.expiry);
        match fetch_subscription(&sub.url, previous_expiry) {
            Ok((body, usage)) => {
                let mut parsed = parse_subscription_text(&body, &sub.id);
                for node in &mut parsed {
                    node.ping_ms = old_pings.get(&node.raw_link).copied();
                }
                let count = parsed.len();
                sub.node_count = count;
                sub.usage = usage;
                sub.updated_at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();

                // Remove existing nodes for this subscription
                cfg.nodes.retain(|n| n.subscription_id.as_deref() != Some(&sub.id));
                cfg.nodes.extend(parsed);
                results.push((sub.name.clone(), Ok(count)));
            }
            Err(e) => {
                results.push((sub.name.clone(), Err(e)));
            }
        }
    }

    if let Some(id) = previous_active.and_then(|prev| relocate_node(&cfg.nodes, &prev)) {
        cfg.active_node_id = Some(id);
    }

    let _ = save_config(cfg);
    results
}

/// Providers rotate link parameters (paths, SNI, keys) on refresh, which
/// changes node ids. Find the same logical server so the user stays on it.
fn relocate_node(nodes: &[ProxyNode], prev: &ProxyNode) -> Option<String> {
    let by = |pred: &dyn Fn(&ProxyNode) -> bool| nodes.iter().find(|n| pred(n)).map(|n| n.id.clone());
    by(&|n| n.id == prev.id)
        .or_else(|| by(&|n| n.raw_link == prev.raw_link))
        .or_else(|| by(&|n| n.name == prev.name && n.server == prev.server && n.port == prev.port))
        .or_else(|| by(&|n| n.name == prev.name))
}

fn fetch_subscription(
    url: &str,
    previous_expiry: Option<SubscriptionExpiry>,
) -> Result<(String, Option<SubscriptionUsage>), String> {
    let resp = ureq::get(url)
        .header("User-Agent", concat!("xrs/", env!("CARGO_PKG_VERSION"), " (v2rayN; Clash)"))
        .call()
        .map_err(|e| format!("Failed to download subscription: {e}"))?;

    let usage = resp.headers().get("subscription-userinfo")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            parse_subscription_usage(value, now, previous_expiry)
        });
    let body = resp
        .into_body()
        .read_to_string()
        .map_err(|e| format!("Failed to read response: {e}"))?;

    Ok((body, usage))
}

fn parse_subscription_usage(
    value: &str,
    now: u64,
    previous_expiry: Option<SubscriptionExpiry>,
) -> Option<SubscriptionUsage> {
    let (mut upload, mut download, mut total_bytes, mut expire) = (None, None, None, None);
    for (key, value) in value.split(';').filter_map(|field| field.split_once('=')) {
        let field = match key.trim().to_ascii_lowercase().as_str() {
            "upload" => &mut upload,
            "download" => &mut download,
            "total" => &mut total_bytes,
            "expire" => &mut expire,
            _ => continue,
        };
        if let Ok(value) = value.trim().parse::<u64>() {
            *field = Some(value);
        }
    }

    let used_bytes = upload.zip(download).map(|(up, down)| up.saturating_add(down));
    let expiry = expire.map(|unix| match (unix, previous_expiry) {
        (0, _) => SubscriptionExpiry::Unlimited,
        (_, Some(previous @ SubscriptionExpiry::At { unix: previous_unix, .. }))
            if previous_unix == unix => previous,
        _ => SubscriptionExpiry::At { unix, first_seen_at: now },
    });
    (used_bytes.is_some() || total_bytes.is_some() || expiry.is_some()).then_some(SubscriptionUsage {
        used_bytes,
        total_bytes,
        expiry,
    })
}

pub fn add_route_rule(cfg: &mut AppConfig, rule: RouteRule) -> Result<(), String> {
    cfg.routing.rules.retain(|r| r.id != rule.id);
    cfg.routing.rules.push(rule);
    save_config(cfg).map_err(|e| e.to_string())
}

pub fn toggle_route_rule(cfg: &mut AppConfig, id_or_name: &str) -> Result<bool, String> {
    let lower = id_or_name.to_lowercase();
    let rule = cfg
        .routing
        .rules
        .iter_mut()
        .find(|r| r.id.to_lowercase() == lower || r.name.to_lowercase().contains(&lower))
        .ok_or_else(|| format!("Rule '{id_or_name}' not found"))?;

    rule.enabled = !rule.enabled;
    let new_state = rule.enabled;
    save_config(cfg).map_err(|e| e.to_string())?;
    Ok(new_state)
}

#[allow(dead_code)]
pub fn remove_route_rule(cfg: &mut AppConfig, id: &str) -> Result<bool, String> {
    let len_before = cfg.routing.rules.len();
    cfg.routing.rules.retain(|r| r.id != id);
    if cfg.routing.rules.len() < len_before {
        save_config(cfg).map_err(|e| e.to_string())?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub fn setup_iran_rule_preset(cfg: &mut AppConfig) -> Result<(), String> {
    let rule = RouteRule {
        id: "iran_bypass".to_string(),
        name: "Iran Bypass (chocolate4u)".to_string(),
        enabled: true,
        description: "Bypasses domestic Iranian domains, *.ir, and IP ranges".to_string(),
        direct_domains: vec!["geosite:ir".to_string(), "regexp:.*\\.ir$".to_string()],
        direct_ips: vec!["geoip:ir".to_string(), "geoip:private".to_string()],
        block_domains: Vec::new(),
        block_ips: Vec::new(),
        proxy_domains: Vec::new(),
        proxy_ips: Vec::new(),
    };
    add_route_rule(cfg, rule)?;

    // The chocolate4u dat files also carry the security categories that the
    // official geodata lacks, so the AdBlock preset regains its extended
    // blocklists once this preset's data is installed.
    if let Some(adblock) = cfg.routing.rules.iter_mut().find(|r| r.id == "adblock") {
        adblock.name = "AdBlock & Malware".to_string();
        adblock.description = "Blocks advertising, tracking, phishing, and malware domains".to_string();
        adblock.block_domains = vec![
            "geosite:category-ads-all".to_string(),
            "geosite:malware".to_string(),
            "geosite:phishing".to_string(),
            "geosite:cryptominers".to_string(),
        ];
        adblock.block_ips = vec!["geoip:malware".to_string(), "geoip:phishing".to_string()];
    }
    save_config(cfg).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_link;

    fn node(link: &str) -> ProxyNode {
        parse_link(link, Some("s".into())).expect("valid link")
    }

    #[test]
    fn relocates_active_node_after_provider_rotates_params() {
        let prev = node("vless://u@fi.example.net:443?path=%2Fold&type=ws#FI1");
        let fresh = vec![
            node("vless://u@de.example.net:443?type=ws#DE1"),
            node("vless://u@fi.example.net:443?path=%2Fnew&type=ws#FI1"),
        ];
        assert_ne!(prev.id, fresh[1].id);
        assert_eq!(relocate_node(&fresh, &prev), Some(fresh[1].id.clone()));
    }

    #[test]
    fn relocation_gives_up_when_server_is_gone() {
        let prev = node("vless://u@fi.example.net:443#FI1");
        let fresh = vec![node("vless://u@de.example.net:443#DE1")];
        assert_eq!(relocate_node(&fresh, &prev), None);
    }

    #[test]
    fn subscription_usage_keeps_the_first_sync_until_expiry_changes() {
        let usage = parse_subscription_usage("upload=0; Download = 50; total=100; expire=300", 100, None)
            .expect("usage");
        assert_eq!(usage.used_bytes, Some(50));
        assert_eq!(usage.total_bytes, Some(100));
        assert_eq!(usage.expiry, Some(SubscriptionExpiry::At { unix: 300, first_seen_at: 100 }));

        let refreshed = parse_subscription_usage("expire=300", 150, usage.expiry).expect("usage");
        assert_eq!(refreshed.expiry, usage.expiry);
        let renewed = parse_subscription_usage("expire=500", 200, refreshed.expiry).expect("usage");
        assert_eq!(renewed.expiry, Some(SubscriptionExpiry::At { unix: 500, first_seen_at: 200 }));
    }

    #[test]
    fn subscription_usage_distinguishes_zero_limits_from_missing_fields() {
        let usage = parse_subscription_usage("upload=2; download=8; total=0; expire=0", 10, None)
            .expect("usage");
        assert_eq!(usage.used_bytes, Some(10));
        assert_eq!(usage.total_bytes, Some(0));
        assert_eq!(usage.expiry, Some(SubscriptionExpiry::Unlimited));

        let partial = parse_subscription_usage("upload=2; download=bad; total=10", 10, None)
            .expect("usage");
        assert_eq!(partial.used_bytes, None);
        assert_eq!(partial.expiry, None);
        assert!(parse_subscription_usage("expire=-1; unknown=1", 10, None).is_none());
    }

    #[test]
    fn partial_config_keeps_nodes_and_defaults_the_rest() {
        let cfg: AppConfig = serde_json::from_str(r#"{"nodes": [], "active_node_id": "x"}"#).expect("parse");
        assert_eq!(cfg.active_node_id.as_deref(), Some("x"));
        assert_eq!(cfg.inbounds.socks_port, 10808);
        assert!(!cfg.routing.rules.is_empty());
        assert_eq!(cfg.dns, crate::model::DnsConfig::default());
        let original = node("vless://u@fi.example.net:443#FI1");
        let cfg: AppConfig = serde_json::from_value(serde_json::json!({
            "nodes": [original], "active_node_id": "x", "inbounds": { "socks_port": 12345 },
            "subscriptions": [{
                "id": "s", "name": "Example", "url": "https://sub.example.net",
                "updated_at": 1, "node_count": 1
            }]
        })).expect("old config");
        assert_eq!(cfg.nodes.len(), 1);
        assert_eq!(cfg.nodes[0].server, "fi.example.net");
        assert_eq!(cfg.inbounds.socks_port, 12345);
        assert_eq!(cfg.dns, crate::model::DnsConfig::default());
        assert!(cfg.subscriptions[0].usage.is_none());
    }
}
