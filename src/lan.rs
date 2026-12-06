use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    process::Command,
    sync::{OnceLock, mpsc},
    thread,
    time::Duration,
};

#[derive(Clone, Debug, Default)]
pub struct LanInfo {
    pub iface: String,
    pub local_ip: String,
    pub prefix: u8,
    pub gateway: Option<String>,
    pub ssid: Option<String>,
    pub signal_dbm: Option<i32>,
    pub channel: Option<u32>,
    pub channel_aps: u32,
    pub freq_mhz: Option<u32>,
    pub rate: Option<String>,
    pub security: Option<String>,
    pub bssid: Option<String>,
    pub dns: Vec<String>,
}

impl LanInfo {
    pub fn subnet(&self) -> String {
        if self.local_ip.is_empty() {
            "-".to_string()
        } else {
            format!("{}/{}", self.local_ip, self.prefix)
        }
    }

    pub fn signal_quality(&self) -> Option<u8> {
        let dbm = self.signal_dbm? as f32;
        Some((((dbm + 90.0) * 2.0).clamp(0.0, 100.0)) as u8)
    }
}

#[derive(Clone, Debug)]
pub struct DeviceSeen {
    pub ip: String,
    pub mac: String,
    pub hostname: Option<String>,
    pub vendor: String,
    pub state: String,
    pub online: bool,
    pub kind: String,
    pub services: Vec<String>,
    pub is_gateway: bool,
    pub is_self: bool,
}

pub fn lan_info(iface: &str) -> LanInfo {
    let mut info = LanInfo {
        iface: iface.to_string(),
        prefix: 24,
        ..Default::default()
    };

    if let Ok(output) = Command::new("ip")
        .args(["-4", "-o", "addr", "show", "dev", iface])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for token in text.split_whitespace() {
            let Some((ip, bits)) = token.split_once('/') else {
                continue;
            };
            if ip.parse::<Ipv4Addr>().is_ok()
                && let Ok(bits) = bits.parse::<u8>()
            {
                info.local_ip = ip.to_string();
                info.prefix = bits;
                break;
            }
        }
    }

    if let Ok(output) = Command::new("ip")
        .args(["route", "show", "default"])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if let Some(pos) = fields.iter().position(|v| *v == "via")
                && let Some(gw) = fields.get(pos + 1)
            {
                info.gateway = Some(gw.to_string());
                break;
            }
        }
    }

    if let Some(wifi) = wifi_details() {
        info.ssid = wifi.ssid;
        info.channel = wifi.channel;
        info.channel_aps = wifi.channel_aps;
        info.freq_mhz = wifi.freq_mhz;
        info.rate = wifi.rate;
        info.security = wifi.security;
        info.bssid = wifi.bssid;
    }
    if info.ssid.is_none() {
        info.ssid = fallback_ssid(iface);
    }
    info.signal_dbm = signal_dbm(iface);
    info.dns = dns_servers(iface);
    info
}

#[derive(Default)]
struct WifiDetails {
    ssid: Option<String>,
    channel: Option<u32>,
    channel_aps: u32,
    freq_mhz: Option<u32>,
    rate: Option<String>,
    security: Option<String>,
    bssid: Option<String>,
}

fn wifi_details() -> Option<WifiDetails> {
    let output = Command::new("nmcli")
        .args([
            "-m",
            "multiline",
            "-f",
            "ACTIVE,SSID,CHAN,FREQ,RATE,SIGNAL,SECURITY,BSSID",
            "dev",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut blocks: Vec<HashMap<String, String>> = Vec::new();
    let mut map: HashMap<String, String> = HashMap::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key == "ACTIVE" && !map.is_empty() {
            blocks.push(std::mem::take(&mut map));
        }
        map.insert(key.to_string(), value.trim().to_string());
    }
    if !map.is_empty() {
        blocks.push(map);
    }
    let active = blocks
        .iter()
        .find(|block| block.get("ACTIVE").map(|v| v == "yes").unwrap_or(false))?;
    let channel = active.get("CHAN").and_then(|v| v.parse::<u32>().ok());
    let channel_aps = channel
        .map(|ch| {
            blocks
                .iter()
                .filter(|block| block.get("CHAN").and_then(|v| v.parse::<u32>().ok()) == Some(ch))
                .count() as u32
        })
        .unwrap_or(0);
    Some(WifiDetails {
        ssid: active.get("SSID").cloned().filter(|v| !v.is_empty()),
        channel,
        channel_aps,
        freq_mhz: active
            .get("FREQ")
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse::<u32>().ok()),
        rate: active.get("RATE").cloned().filter(|v| !v.is_empty()),
        security: active.get("SECURITY").cloned().filter(|v| !v.is_empty()),
        bssid: active.get("BSSID").cloned().filter(|v| !v.is_empty()),
    })
}

fn fallback_ssid(iface: &str) -> Option<String> {
    if let Ok(output) = Command::new("nmcli")
        .args([
            "-t",
            "-f",
            "ACTIVE,SSID",
            "dev",
            "wifi",
            "list",
            "--rescan",
            "no",
        ])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("yes:") {
                let name = name.replace("\\:", ":");
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    if let Ok(output) = Command::new("wpa_cli")
        .args(["-i", iface, "status"])
        .output()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("ssid=")
                && !name.is_empty()
            {
                return Some(name.to_string());
            }
        }
    }
    None
}

pub fn signal_dbm(iface: &str) -> Option<i32> {
    let text = fs::read_to_string("/proc/net/wireless").ok()?;
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if name.trim() != iface {
            continue;
        }
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let level = fields.get(2)?;
        let value = level.trim_end_matches('.').parse::<f32>().ok()?;
        return Some(value as i32);
    }
    None
}

fn dns_servers(iface: &str) -> Vec<String> {
    if let Ok(output) = Command::new("resolvectl").args(["dns", iface]).output() {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some((_, rest)) = text.split_once(':') {
            let servers: Vec<String> = rest
                .split_whitespace()
                .filter(|value| value.parse::<std::net::IpAddr>().is_ok())
                .take(3)
                .map(str::to_string)
                .collect();
            if !servers.is_empty() {
                return servers;
            }
        }
    }
    let Ok(text) = fs::read_to_string("/etc/resolv.conf") else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            match (parts.next(), parts.next()) {
                (Some("nameserver"), Some(addr)) => Some(addr.to_string()),
                _ => None,
            }
        })
        .take(3)
        .collect()
}

pub fn scan(iface: &str) -> (LanInfo, Vec<DeviceSeen>) {
    let info = lan_info(iface);
    let Ok(local) = info.local_ip.parse::<Ipv4Addr>() else {
        return (info, Vec::new());
    };

    let hosts = host_range(local, info.prefix);
    let alive = probe_hosts(&hosts);
    thread::sleep(Duration::from_millis(250));

    let neigh = read_neigh(iface);
    let self_mac = fs::read_to_string(format!("/sys/class/net/{iface}/address"))
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|_| "-".to_string());
    let self_name = Command::new("hostname")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|v| !v.is_empty());

    let gateway = info.gateway.clone();
    let alive_set: HashSet<String> = alive.iter().map(ToString::to_string).collect();
    let mut entries: Vec<(String, String, String, bool, bool, bool)> = Vec::new();

    for ip in alive {
        let key = ip.to_string();
        if key == info.local_ip {
            continue;
        }
        let (mac, state) = neigh
            .get(&key)
            .cloned()
            .unwrap_or_else(|| ("-".to_string(), "UNKNOWN".to_string()));
        let is_gateway = gateway.as_deref() == Some(key.as_str());
        entries.push((key, mac, state, true, is_gateway, false));
    }

    for (ip, (mac, state)) in &neigh {
        if ip == &info.local_ip || entries.iter().any(|e| &e.0 == ip) {
            continue;
        }
        let Ok(addr) = ip.parse::<Ipv4Addr>() else {
            continue;
        };
        if !same_subnet(addr, local, info.prefix) {
            continue;
        }
        let is_gateway = gateway.as_deref() == Some(ip.as_str());
        let online =
            matches!(state.as_str(), "REACHABLE" | "DELAY" | "PROBE") || alive_set.contains(ip);
        entries.push((
            ip.clone(),
            mac.clone(),
            state.clone(),
            online,
            is_gateway,
            false,
        ));
    }

    if let Some(gw) = &gateway
        && !entries.iter().any(|e| &e.0 == gw)
        && let Some((mac, state)) = neigh.get(gw)
    {
        entries.push((gw.clone(), mac.clone(), state.clone(), true, true, false));
    }

    entries.push((
        info.local_ip.clone(),
        self_mac,
        "REACHABLE".to_string(),
        true,
        false,
        true,
    ));

    let names = resolve_hostnames(&entries.iter().map(|e| e.0.clone()).collect::<Vec<_>>());
    let services = browse_services(local, info.prefix);
    let mut devices: Vec<DeviceSeen> = entries
        .into_iter()
        .map(|(ip, mac, state, online, is_gateway, is_self)| {
            let hostname = if is_self {
                self_name.clone()
            } else {
                names.get(&ip).cloned()
            };
            let vendor = vendor_for(&mac);
            let svc = services.get(&ip).cloned().unwrap_or_default();
            let kind = classify(&svc, hostname.as_deref(), &vendor, is_gateway, is_self);
            DeviceSeen {
                ip,
                mac,
                hostname,
                vendor,
                state,
                online,
                kind,
                services: svc,
                is_gateway,
                is_self,
            }
        })
        .collect();

    devices.sort_by(|a, b| {
        b.is_gateway
            .cmp(&a.is_gateway)
            .then(b.is_self.cmp(&a.is_self))
            .then_with(|| ip_key(&a.ip).cmp(&ip_key(&b.ip)))
    });
    (info, devices)
}

fn browse_services(local: Ipv4Addr, prefix: u8) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let Ok(output) = Command::new("timeout")
        .args(["1.6", "avahi-browse", "-artp"])
        .output()
    else {
        return map;
    };
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if !line.starts_with("=;") {
            continue;
        }
        let fields: Vec<&str> = line.split(';').collect();
        if fields.len() < 8 || fields[2] != "IPv4" {
            continue;
        }
        let Ok(addr) = fields[7].parse::<Ipv4Addr>() else {
            continue;
        };
        if !same_subnet(addr, local, prefix) {
            continue;
        }
        let stype = fields[4];
        let clean = stype
            .trim_start_matches('_')
            .split("._")
            .next()
            .unwrap_or(stype)
            .to_string();
        if clean.is_empty() {
            continue;
        }
        let list = map.entry(addr.to_string()).or_default();
        if !list.contains(&clean) {
            list.push(clean);
        }
    }
    map
}

fn classify(
    services: &[String],
    hostname: Option<&str>,
    vendor: &str,
    is_gateway: bool,
    is_self: bool,
) -> String {
    if is_gateway {
        return "router".to_string();
    }
    if is_self {
        return "computer".to_string();
    }
    let has = |name: &str| services.iter().any(|service| service == name);
    if has("googlecast") || has("androidtvremote2") {
        return "tv".to_string();
    }
    if has("ipp") || has("ipps") || has("printer") {
        return "printer".to_string();
    }
    if has("smb") || has("afpovertcp") || has("nfs") {
        return "nas".to_string();
    }
    if has("spotify-connect") || has("raop") {
        return "speaker".to_string();
    }
    if has("adb-tls-connect") || has("adb") {
        return "phone".to_string();
    }
    if has("airplay") || has("companion-link") {
        return "apple".to_string();
    }
    if has("ssh") {
        return "server".to_string();
    }
    if has("workstation") {
        return "computer".to_string();
    }
    if has("hap") {
        return "smart home".to_string();
    }
    let host = hostname.unwrap_or("").to_ascii_lowercase();
    if [
        "android", "iphone", "ipad", "pixel", "galaxy", "redmi", "oneplus",
    ]
    .iter()
    .any(|hint| host.contains(hint))
    {
        return "phone".to_string();
    }
    if ["desktop", "laptop", "pc-", "thinkpad", "macbook"]
        .iter()
        .any(|hint| host.contains(hint))
    {
        return "computer".to_string();
    }
    let vendor = vendor.to_ascii_lowercase();
    if [
        "samsung", "xiaomi", "apple", "huawei", "oneplus", "oppo", "vivo", "motorola", "google",
        "realme",
    ]
    .iter()
    .any(|hint| vendor.contains(hint))
    {
        return "phone".to_string();
    }
    "device".to_string()
}

fn host_range(local: Ipv4Addr, prefix: u8) -> Vec<Ipv4Addr> {
    let prefix = prefix.clamp(16, 30);
    let (network, bits) = if prefix >= 24 {
        (u32::from(local) & (!0u32 << (32 - prefix)), 32 - prefix)
    } else {
        (u32::from(local) & 0xFFFF_FF00, 8)
    };
    let count = 1u32 << bits;
    let mut hosts = Vec::with_capacity((count as usize).saturating_sub(2));
    for offset in 1..count.saturating_sub(1) {
        let ip = Ipv4Addr::from(network + offset);
        if ip != local {
            hosts.push(ip);
        }
    }
    hosts
}

fn probe_hosts(hosts: &[Ipv4Addr]) -> Vec<Ipv4Addr> {
    if hosts.is_empty() {
        return Vec::new();
    }
    let workers = 48.min(hosts.len());
    let chunk = hosts.len().div_ceil(workers);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        for part in hosts.chunks(chunk) {
            let tx = tx.clone();
            scope.spawn(move || {
                for ip in part {
                    if tcp_alive(*ip) {
                        let _ = tx.send(*ip);
                    }
                }
            });
        }
    });
    drop(tx);
    let mut alive: Vec<Ipv4Addr> = rx.iter().collect();
    alive.sort();
    alive
}

fn tcp_alive(ip: Ipv4Addr) -> bool {
    for port in [9u16, 80] {
        let addr = SocketAddr::new(ip.into(), port);
        match TcpStream::connect_timeout(&addr, Duration::from_millis(250)) {
            Ok(_) => return true,
            Err(err) if err.kind() == ErrorKind::ConnectionRefused => return true,
            _ => {}
        }
    }
    false
}

fn read_neigh(iface: &str) -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let Ok(output) = Command::new("ip")
        .args(["neigh", "show", "dev", iface])
        .output()
    else {
        return map;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let mac = fields
            .iter()
            .position(|v| *v == "lladdr")
            .and_then(|idx| fields.get(idx + 1))
            .copied();
        let Some(mac) = mac else {
            continue;
        };
        let state = fields.last().copied().unwrap_or("UNKNOWN").to_string();
        map.insert(fields[0].to_string(), (mac.to_string(), state));
    }
    map
}

fn resolve_hostnames(ips: &[String]) -> HashMap<String, String> {
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        for ip in ips.iter().take(40) {
            let tx = tx.clone();
            scope.spawn(move || {
                if let Some(name) = resolve_one(ip) {
                    let _ = tx.send((ip.clone(), name));
                }
            });
        }
    });
    drop(tx);
    rx.iter().collect()
}

fn resolve_one(ip: &str) -> Option<String> {
    let output = Command::new("timeout")
        .args(["0.6", "avahi-resolve", "-a", ip])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?;
    let name = line.split_once('\t')?.1.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

fn oui_db() -> &'static HashMap<String, String> {
    static DB: OnceLock<HashMap<String, String>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut map = HashMap::new();
        for path in [
            "/usr/share/ieee-data/oui.txt",
            "/usr/share/misc/oui.txt",
            "/var/lib/ieee-data/oui.txt",
        ] {
            let Ok(text) = fs::read_to_string(path) else {
                continue;
            };
            for line in text.lines() {
                let Some((prefix, rest)) = line.split_once("(hex)") else {
                    continue;
                };
                let key = prefix.trim().replace('-', "");
                if key.len() == 6 && key.chars().all(|c| c.is_ascii_hexdigit()) {
                    map.insert(key.to_uppercase(), rest.trim().to_string());
                }
            }
            break;
        }
        map
    })
}

pub fn vendor_for(mac: &str) -> String {
    let clean: String = mac.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() < 6 {
        return "Unknown".to_string();
    }
    let prefix = clean[..6].to_uppercase();
    if let Some(vendor) = oui_db().get(&prefix) {
        return vendor.clone();
    }
    if let Ok(first) = u8::from_str_radix(&clean[..2], 16)
        && first & 0x02 != 0
    {
        return "Private MAC".to_string();
    }
    "Unknown".to_string()
}

fn same_subnet(ip: Ipv4Addr, local: Ipv4Addr, prefix: u8) -> bool {
    let prefix = prefix.clamp(8, 30);
    let mask = !0u32 << (32 - prefix);
    (u32::from(ip) & mask) == (u32::from(local) & mask)
}

fn ip_key(ip: &str) -> u32 {
    ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX)
}
