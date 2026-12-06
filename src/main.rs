use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use wifitop::lan;
use wifitop::sampler::{Sampler, wireless_ifaces};

struct Args {
    interval_ms: u64,
    once: bool,
    json: bool,
    scan: bool,
    ifaces: Vec<String>,
    log: Option<String>,
}

fn usage() -> ! {
    eprintln!(
        "wifitop 0.3.0 — live per-destination traffic monitor

usage: wifitop [options]

  --once              print one snapshot and exit
  --scan              discover LAN devices and exit
  --json              JSON output (JSONL when running continuously)
  --interval <ms>     sampling interval, default 1000
  --iface <name>      interface to show (repeatable, default: all wireless)
  --log <path>        append per-tick CSV accounting to file
  -h, --help          this help

note: per-connection bytes come from ss(8), so only TCP sockets that are
open during a sample are attributed; interface totals are exact."
    );
    std::process::exit(0)
}

fn parse_args() -> Args {
    let mut args = Args {
        interval_ms: 1000,
        once: false,
        json: false,
        scan: false,
        ifaces: Vec::new(),
        log: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--once" => args.once = true,
            "--json" => args.json = true,
            "--scan" => args.scan = true,
            "--interval" => {
                args.interval_ms = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|v| *v >= 100)
                    .unwrap_or(1000);
            }
            "--iface" => {
                if let Some(v) = it.next() {
                    args.ifaces.push(v);
                }
            }
            "--log" => args.log = it.next(),
            "-h" | "--help" => usage(),
            other => {
                eprintln!("unknown argument: {other}");
                usage();
            }
        }
    }
    if args.ifaces.is_empty() {
        args.ifaces = wireless_ifaces();
    }
    args
}

fn human(bytes: f64, rate: bool) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let number = if unit == 0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    };
    let suffix = if rate { "/s" } else { "" };
    format!("{number} {}{suffix}", UNITS[unit])
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn open_log(path: &str) -> Option<File> {
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(mut file) => {
            let empty = file.metadata().map(|m| m.len() == 0).unwrap_or(true);
            if empty {
                let _ = writeln!(file, "ts,kind,name,remote,pid,comm,down,up");
            }
            Some(file)
        }
        Err(err) => {
            eprintln!("cannot open log {path}: {err}");
            None
        }
    }
}

fn run_scan(args: &Args) {
    let iface = args
        .ifaces
        .first()
        .cloned()
        .or_else(|| wireless_ifaces().first().cloned())
        .unwrap_or_default();
    let (info, devices) = lan::scan(&iface);
    if args.json {
        let mut out = format!(
            "{{\"lan\":{{\"iface\":\"{}\",\"local_ip\":\"{}\",\"prefix\":{},\"gateway\":{},\"ssid\":{},\"signal_dbm\":{},\"channel\":{},\"channel_aps\":{},\"security\":{},\"rate\":{},\"bssid\":{},\"dns\":[",
            json_escape(&info.iface),
            json_escape(&info.local_ip),
            info.prefix,
            json_opt(info.gateway.as_deref()),
            json_opt(info.ssid.as_deref()),
            info.signal_dbm
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".to_string()),
            info.channel
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".to_string()),
            info.channel_aps,
            json_opt(info.security.as_deref()),
            json_opt(info.rate.as_deref()),
            json_opt(info.bssid.as_deref()),
        );
        for (idx, dns) in info.dns.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str(&format!("\"{}\"", json_escape(dns)));
        }
        out.push_str("]},\"devices\":[");
        for (idx, device) in devices.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let services: Vec<String> = device
                .services
                .iter()
                .map(|service| format!("\"{}\"", json_escape(service)))
                .collect();
            out.push_str(&format!(
                "{{\"ip\":\"{}\",\"mac\":\"{}\",\"hostname\":{},\"vendor\":\"{}\",\"state\":\"{}\",\"kind\":\"{}\",\"services\":[{}],\"online\":{},\"gateway\":{},\"self\":{}}}",
                json_escape(&device.ip),
                json_escape(&device.mac),
                json_opt(device.hostname.as_deref()),
                json_escape(&device.vendor),
                json_escape(&device.state),
                json_escape(&device.kind),
                services.join(","),
                device.online,
                device.is_gateway,
                device.is_self
            ));
        }
        out.push_str("]}");
        println!("{out}");
        return;
    }

    println!(
        "wifitop scan  {}  {}",
        info.iface,
        info.ssid.as_deref().unwrap_or("-")
    );
    println!(
        "local {}   gateway {}   dns {}",
        info.subnet(),
        info.gateway.as_deref().unwrap_or("-"),
        if info.dns.is_empty() {
            "-".to_string()
        } else {
            info.dns.join(", ")
        }
    );
    if let Some(dbm) = info.signal_dbm {
        let mut details = Vec::new();
        if let Some(channel) = info.channel {
            details.push(format!("ch {channel}"));
        }
        if let Some(security) = &info.security {
            details.push(security.clone());
        }
        if let Some(rate) = &info.rate {
            details.push(rate.clone());
        }
        println!(
            "signal {} dBm (~{}%){}",
            dbm,
            info.signal_quality().unwrap_or(0),
            if details.is_empty() {
                String::new()
            } else {
                format!(" · {}", details.join(" · "))
            }
        );
    }
    println!(
        "online: {}/{}",
        devices.iter().filter(|device| device.online).count(),
        devices.len()
    );
    println!(
        "  {:<15} {:<17} {:<12} {:<28} HOST",
        "IP", "MAC", "TYPE", "VENDOR"
    );
    for device in &devices {
        let mut tags = String::new();
        if device.is_gateway {
            tags.push_str(" [gateway]");
        }
        if device.is_self {
            tags.push_str(" [this host]");
        }
        if !device.online {
            tags.push_str(" [offline]");
        }
        println!(
            "  {:<15} {:<17} {:<12} {:<28} {}{}",
            device.ip,
            device.mac,
            truncate(&device.kind, 11),
            truncate(&device.vendor, 27),
            device.hostname.as_deref().unwrap_or("-"),
            tags
        );
    }
}

fn json_opt(value: Option<&str>) -> String {
    value
        .map(|v| format!("\"{}\"", json_escape(v)))
        .unwrap_or_else(|| "null".to_string())
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn main() {
    let args = parse_args();
    if args.scan {
        run_scan(&args);
        return;
    }
    let mut log = args.log.as_deref().and_then(open_log);
    let mut sampler = Sampler::new(args.ifaces.clone());

    let seed_delay = if args.once { 500 } else { args.interval_ms };
    thread::sleep(Duration::from_millis(seed_delay));
    let mut last_tick = Instant::now() - Duration::from_millis(seed_delay);

    loop {
        let tick_started = Instant::now();
        let elapsed = tick_started
            .duration_since(last_tick)
            .as_secs_f64()
            .max(0.001);
        last_tick = tick_started;
        let snap = sampler.tick(Duration::from_secs_f64(elapsed));

        if let Some(file) = log.as_mut() {
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            for iface in sampler.ifaces() {
                let (down, up) = snap.iface_rates.get(iface).copied().unwrap_or((0.0, 0.0));
                let _ = writeln!(
                    file,
                    "{ts},iface,{iface},-,0,-,{:.0},{:.0}",
                    down * elapsed,
                    up * elapsed
                );
            }
            for (dest, rate) in &snap.dest_rates {
                let _ = writeln!(
                    file,
                    "{ts},dest,{},{}:{},{},{},{},{}",
                    dest.netid,
                    dest.host,
                    dest.port,
                    dest.pid.map(|v| v.to_string()).unwrap_or_default(),
                    dest.comm,
                    rate.down,
                    rate.up
                );
            }
        }

        if args.json {
            let mut out = String::from("{\"interfaces\":[");
            for (idx, iface) in sampler.ifaces().iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let (down, up) = snap.iface_rates.get(iface).copied().unwrap_or((0.0, 0.0));
                let total = snap.iface_totals.get(iface).cloned().unwrap_or_default();
                out.push_str(&format!(
                    "{{\"name\":\"{}\",\"down_rate\":{:.0},\"up_rate\":{:.0},\"down_total\":{},\"up_total\":{}}}",
                    json_escape(iface),
                    down,
                    up,
                    total.0,
                    total.1
                ));
            }
            out.push_str("],\"destinations\":[");
            let mut rows: Vec<_> = snap.dest_rates.iter().collect();
            rows.sort_by_key(|(_, rate)| std::cmp::Reverse(rate.down + rate.up));
            for (idx, (dest, rate)) in rows.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let total = snap.dest_totals.get(*dest).cloned().unwrap_or_default();
                out.push_str(&format!(
                    "{{\"netid\":\"{}\",\"host\":\"{}\",\"port\":{},\"pid\":{},\"comm\":\"{}\",\"down\":{},\"up\":{},\"down_total\":{},\"up_total\":{}}}",
                    json_escape(&dest.netid),
                    json_escape(&dest.host),
                    dest.port,
                    dest.pid
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "null".to_string()),
                    json_escape(&dest.comm),
                    rate.down,
                    rate.up,
                    total.down,
                    total.up
                ));
            }
            out.push_str("]}");
            println!("{out}");
        } else {
            let mut out = String::new();
            out.push_str("\x1b[2J\x1b[H");
            out.push_str(&format!("wifitop   {}\n", sampler.ifaces().join(", ")));
            let mut total_down = 0.0;
            let mut total_up = 0.0;
            for iface in sampler.ifaces() {
                let (down, up) = snap.iface_rates.get(iface).copied().unwrap_or((0.0, 0.0));
                total_down += down;
                total_up += up;
                let total = snap.iface_totals.get(iface).cloned().unwrap_or_default();
                out.push_str(&format!(
                    "  {:<8}  down {:>10}  up {:>10}   total {:>10} / {:>10}\n",
                    iface,
                    human(down, true),
                    human(up, true),
                    human(total.0 as f64, false),
                    human(total.1 as f64, false),
                ));
            }
            out.push_str(&format!(
                "  {:<8}  down {:>10}  up {:>10}\n",
                "ALL",
                human(total_down, true),
                human(total_up, true)
            ));
            out.push('\n');
            out.push_str(&format!(
                "  {:<18} {:<26} {:>12} {:>12}\n",
                "PROCESS", "REMOTE", "DOWN", "UP"
            ));
            let mut rows: Vec<_> = snap.dest_rates.iter().collect();
            rows.sort_by_key(|(_, rate)| std::cmp::Reverse(rate.down + rate.up));
            if rows.is_empty() {
                out.push_str("  no active TCP transfers in this interval\n");
            }
            for (dest, rate) in rows.into_iter().take(15) {
                let remote = format!("{}:{}", dest.host, dest.port);
                out.push_str(&format!(
                    "  {:<18.18} {:<26.26} {:>12} {:>12}\n",
                    dest.comm,
                    remote,
                    human(rate.down as f64, true),
                    human(rate.up as f64, true)
                ));
            }
            out.push('\n');
            out.push_str("  totals are for this run; press Ctrl-C to stop\n");
            print!("{out}");
            let _ = io::stdout().flush();
        }

        if args.once {
            break;
        }
        thread::sleep(Duration::from_millis(args.interval_ms));
    }
}
