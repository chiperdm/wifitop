use std::{
    collections::{HashMap, HashSet},
    fs, io,
    process::Command,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SockKey {
    pub netid: String,
    pub local: String,
    pub peer: String,
    pub pid: Option<u32>,
    pub comm: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DestKey {
    pub netid: String,
    pub host: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub comm: String,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Totals {
    pub down: u64,
    pub up: u64,
}

impl Totals {
    pub fn sum(&self) -> u64 {
        self.down + self.up
    }
}

#[derive(Clone, Debug)]
pub struct Neighbor {
    pub ip: String,
    pub mac: String,
    pub iface: String,
    pub state: String,
}

#[derive(Clone, Default, Debug)]
pub struct Snapshot {
    pub iface_rates: HashMap<String, (f64, f64)>,
    pub iface_totals: HashMap<String, (u64, u64)>,
    pub dest_rates: HashMap<DestKey, Totals>,
    pub dest_totals: HashMap<DestKey, Totals>,
    pub neighbors: Vec<Neighbor>,
}

pub struct Sampler {
    ifaces: Vec<String>,
    last_if: HashMap<String, (u64, u64)>,
    totals_if: HashMap<String, (u64, u64)>,
    last_sock: HashMap<SockKey, (u64, u64)>,
    totals_dest: HashMap<DestKey, Totals>,
}

struct Conn {
    key: SockKey,
    dest: DestKey,
    sent: u64,
    recv: u64,
}

impl Sampler {
    pub fn new(ifaces: Vec<String>) -> Self {
        let mut sampler = Self {
            ifaces,
            last_if: HashMap::new(),
            totals_if: HashMap::new(),
            last_sock: HashMap::new(),
            totals_dest: HashMap::new(),
        };
        let seed_if = read_net_dev();
        for iface in &sampler.ifaces {
            if let Some(&(rx, tx)) = seed_if.get(iface) {
                sampler.last_if.insert(iface.clone(), (rx, tx));
            }
        }
        if let Ok(text) = run_ss() {
            for conn in parse_ss(&text) {
                sampler
                    .last_sock
                    .insert(conn.key.clone(), (conn.sent, conn.recv));
            }
        }
        sampler
    }

    pub fn ifaces(&self) -> &[String] {
        &self.ifaces
    }

    pub fn tick(&mut self, elapsed: Duration) -> Snapshot {
        let secs = elapsed.as_secs_f64().max(0.001);
        let mut snap = Snapshot::default();

        let now_if = read_net_dev();
        for iface in &self.ifaces {
            let (rx, tx) = now_if.get(iface).copied().unwrap_or((0, 0));
            let (drx, dtx) = match self.last_if.get(iface) {
                Some(&(prev_rx, prev_tx)) => {
                    (rx.saturating_sub(prev_rx), tx.saturating_sub(prev_tx))
                }
                None => (0, 0),
            };
            snap.iface_rates
                .insert(iface.clone(), (drx as f64 / secs, dtx as f64 / secs));
            let total = self.totals_if.entry(iface.clone()).or_default();
            total.0 += drx;
            total.1 += dtx;
            snap.iface_totals.insert(iface.clone(), *total);
            self.last_if.insert(iface.clone(), (rx, tx));
        }

        let conns = match run_ss() {
            Ok(text) => parse_ss(&text),
            Err(err) => {
                eprintln!("ss failed: {err}");
                Vec::new()
            }
        };
        let mut seen = HashSet::new();
        for conn in &conns {
            seen.insert(conn.key.clone());
            if let Some(&(prev_sent, prev_recv)) = self.last_sock.get(&conn.key) {
                let down = conn.recv.saturating_sub(prev_recv);
                let up = conn.sent.saturating_sub(prev_sent);
                if down > 0 || up > 0 {
                    let total = self.totals_dest.entry(conn.dest.clone()).or_default();
                    total.down += down;
                    total.up += up;
                    let rate = snap.dest_rates.entry(conn.dest.clone()).or_default();
                    rate.down += down;
                    rate.up += up;
                }
            }
            self.last_sock
                .insert(conn.key.clone(), (conn.sent, conn.recv));
        }
        self.last_sock.retain(|key, _| seen.contains(key));

        snap.dest_totals = self.totals_dest.clone();
        snap.neighbors = read_neigh();
        snap
    }
}

pub fn wireless_ifaces() -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(rd) = fs::read_dir("/sys/class/net") {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().join("wireless").exists() {
                v.push(name);
            }
        }
    }
    if v.is_empty()
        && let Ok(rd) = fs::read_dir("/sys/class/net")
    {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name != "lo" {
                v.push(name);
            }
        }
    }
    v.sort();
    v
}

pub fn read_neigh() -> Vec<Neighbor> {
    let Ok(output) = Command::new("ip").args(["neigh", "show"]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let after = |key: &str| {
            fields
                .iter()
                .position(|v| *v == key)
                .and_then(|idx| fields.get(idx + 1))
                .copied()
                .unwrap_or("-")
        };
        out.push(Neighbor {
            ip: fields[0].to_string(),
            mac: after("lladdr").to_string(),
            iface: after("dev").to_string(),
            state: fields.last().copied().unwrap_or("-").to_string(),
        });
    }
    out.sort_by(|a, b| a.ip.cmp(&b.ip));
    out
}

fn read_net_dev() -> HashMap<String, (u64, u64)> {
    let mut map = HashMap::new();
    let Ok(text) = fs::read_to_string("/proc/net/dev") else {
        return map;
    };
    for line in text.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let fields: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        if fields.len() >= 9 {
            map.insert(name.trim().to_string(), (fields[0], fields[8]));
        }
    }
    map
}

fn run_ss() -> io::Result<String> {
    let output = Command::new("ss")
        .args(["-H", "-t", "-u", "-i", "-n", "-p"])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn parse_ss(text: &str) -> Vec<Conn> {
    let mut out: Vec<Conn> = Vec::new();
    let mut current: Option<usize> = None;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let indented = line.chars().next().is_some_and(char::is_whitespace);
        if !indented {
            match parse_sock_line(line) {
                Some(conn) => {
                    out.push(conn);
                    current = Some(out.len() - 1);
                }
                None => current = None,
            }
            continue;
        }
        if let Some(idx) = current
            && let (Some(sent), Some(recv)) = (
                field_u64(line, "bytes_sent:"),
                field_u64(line, "bytes_received:"),
            )
        {
            out[idx].sent = sent;
            out[idx].recv = recv;
        }
    }
    out
}

fn parse_sock_line(line: &str) -> Option<Conn> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 6 {
        return None;
    }
    let netid = fields[0];
    if netid != "tcp" && netid != "udp" {
        return None;
    }
    let local = fields[4];
    let peer = fields[5];
    let (host, port) = split_addr(peer)?;
    if host == "*" || port == 0 || is_loopback(&host) {
        return None;
    }
    let (pid, comm) = parse_users(line);
    Some(Conn {
        key: SockKey {
            netid: netid.to_string(),
            local: local.to_string(),
            peer: peer.to_string(),
            pid,
            comm: comm.clone(),
        },
        dest: DestKey {
            netid: netid.to_string(),
            host,
            port,
            pid,
            comm,
        },
        sent: 0,
        recv: 0,
    })
}

fn split_addr(value: &str) -> Option<(String, u16)> {
    let (host, port) = value.rsplit_once(':')?;
    let mut host = host.trim_start_matches('[').trim_end_matches(']');
    if let Some((base, _)) = host.split_once('%') {
        host = base;
    }
    let port = port.parse().ok()?;
    Some((host.to_string(), port))
}

fn is_loopback(host: &str) -> bool {
    host == "::1" || host == "localhost" || host.starts_with("127.")
}

fn parse_users(line: &str) -> (Option<u32>, String) {
    let Some(pos) = line.find("users:((") else {
        return (None, "?".to_string());
    };
    let rest = &line[pos + 8..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let (comm, tail) = match rest.find("\",pid=") {
        Some(idx) => (&rest[..idx], &rest[idx + 6..]),
        None => (rest, ""),
    };
    let pid = tail.split(',').next().and_then(|v| v.parse().ok());
    let comm = if comm.is_empty() { "?" } else { comm };
    (pid, comm.to_string())
}

fn field_u64(line: &str, key: &str) -> Option<u64> {
    let pos = line.find(key)?;
    let digits: String = line[pos + key.len()..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}
