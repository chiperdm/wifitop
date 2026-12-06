use std::{
    collections::{HashSet, VecDeque},
    fs,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin,
    RichText, Stroke,
};
use wifitop::lan::{DeviceSeen, LanInfo};
use wifitop::sampler::{DestKey, Sampler, Snapshot, Totals, wireless_ifaces};

const BG: Color32 = Color32::from_rgb(9, 12, 18);
const PANEL: Color32 = Color32::from_rgb(14, 19, 27);
const CARD: Color32 = Color32::from_rgb(19, 26, 36);
const BORDER: Color32 = Color32::from_rgb(36, 46, 60);
const TEXT: Color32 = Color32::from_rgb(231, 238, 246);
const MUTED: Color32 = Color32::from_rgb(124, 138, 155);
const ACCENT: Color32 = Color32::from_rgb(45, 212, 191);
const ACCENT2: Color32 = Color32::from_rgb(167, 139, 250);
const WARN: Color32 = Color32::from_rgb(251, 191, 36);
const OFFLINE: Color32 = Color32::from_rgb(90, 102, 118);
const ROW_H: f32 = 40.0;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Traffic,
    Devices,
}

enum ScanEvent {
    Started,
    Done(Box<LanInfo>, Vec<DeviceSeen>),
}

struct DeviceRow {
    ip: String,
    mac: String,
    hostname: Option<String>,
    vendor: String,
    kind: String,
    services: Vec<String>,
    state: String,
    online: bool,
    first_seen: u64,
    last_seen: u64,
    is_gateway: bool,
    is_self: bool,
}

struct ProbeSample {
    gateway: Option<f32>,
    internet: Option<f32>,
    signal: Option<i32>,
}

struct WifitopApp {
    rx: Receiver<Snapshot>,
    snap: Snapshot,
    down_hist: VecDeque<f64>,
    up_hist: VecDeque<f64>,
    peak_down: f64,
    peak_up: f64,
    started: Instant,
    last_rx: Instant,
    tab: Tab,
    scan_rx: Receiver<ScanEvent>,
    scan_tx: mpsc::Sender<()>,
    scanning: bool,
    lan: Option<LanInfo>,
    devices: Vec<DeviceRow>,
    last_scan: Option<Instant>,
    probe_rx: Receiver<ProbeSample>,
    rtt_hist: VecDeque<Option<f32>>,
    inet_hist: VecDeque<Option<f32>>,
    signal_hist: VecDeque<f64>,
    query: String,
    new_devices: Vec<String>,
    spoof_alert: Option<String>,
    gateway_mac: Option<String>,
    report_new: bool,
    status: Option<(String, Instant)>,
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 800.0])
            .with_min_inner_size([900.0, 660.0])
            .with_title("wifitop — LAN cockpit"),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "wifitop",
        options,
        Box::new(|cc| Ok(Box::new(WifitopApp::new(cc)))),
    )
}

impl WifitopApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        install_style(&cc.egui_ctx);

        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut sampler = Sampler::new(wireless_ifaces());
            let mut last = Instant::now();
            loop {
                thread::sleep(Duration::from_millis(900));
                let now = Instant::now();
                let snap = sampler.tick(now.duration_since(last));
                last = now;
                if tx.send(snap).is_err() {
                    break;
                }
            }
        });

        let iface = wireless_ifaces().into_iter().next().unwrap_or_default();
        let (scan_tx, scan_rx) = mpsc::channel();
        let (trigger_tx, trigger_rx) = mpsc::channel::<()>();
        let scan_iface = iface.clone();
        thread::spawn(move || {
            loop {
                let _ = scan_tx.send(ScanEvent::Started);
                let (lan, devices) = wifitop::lan::scan(&scan_iface);
                if scan_tx
                    .send(ScanEvent::Done(Box::new(lan), devices))
                    .is_err()
                {
                    break;
                }
                match trigger_rx.recv_timeout(Duration::from_secs(25)) {
                    Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        let (probe_tx, probe_rx) = mpsc::channel();
        let probe_iface = iface.clone();
        thread::spawn(move || {
            let gateway = wifitop::lan::lan_info(&probe_iface).gateway;
            loop {
                let gateway_rtt = gateway.as_deref().and_then(|ip| tcp_rtt(ip, 80));
                let internet_rtt = tcp_rtt("1.1.1.1", 443);
                let signal = wifitop::lan::signal_dbm(&probe_iface);
                if probe_tx
                    .send(ProbeSample {
                        gateway: gateway_rtt,
                        internet: internet_rtt,
                        signal,
                    })
                    .is_err()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(2000));
            }
        });

        let history_existed = history_path().exists();
        let devices = load_history();
        let tab = if std::env::args().any(|arg| arg == "--traffic") {
            Tab::Traffic
        } else {
            Tab::Devices
        };
        let now = Instant::now();
        Self {
            rx,
            snap: Snapshot::default(),
            down_hist: VecDeque::with_capacity(90),
            up_hist: VecDeque::with_capacity(90),
            peak_down: 0.0,
            peak_up: 0.0,
            started: now,
            last_rx: now,
            tab,
            scan_rx,
            scan_tx: trigger_tx,
            scanning: true,
            lan: None,
            devices,
            last_scan: None,
            probe_rx,
            rtt_hist: VecDeque::with_capacity(30),
            inet_hist: VecDeque::with_capacity(30),
            signal_hist: VecDeque::with_capacity(120),
            query: String::new(),
            new_devices: Vec::new(),
            spoof_alert: None,
            gateway_mac: None,
            report_new: history_existed,
            status: None,
        }
    }

    fn merge_devices(&mut self, devices: Vec<DeviceSeen>) {
        let now = now_unix();
        let mut seen = HashSet::new();
        for device in devices {
            seen.insert(device.ip.clone());
            if let Some(row) = self.devices.iter_mut().find(|r| r.ip == device.ip) {
                row.mac = device.mac.clone();
                row.hostname = device.hostname.clone();
                row.vendor = device.vendor.clone();
                row.kind = device.kind.clone();
                row.services = device.services.clone();
                row.state = device.state.clone();
                row.online = device.online;
                if device.online {
                    row.last_seen = now;
                }
                row.is_gateway = device.is_gateway;
                row.is_self = device.is_self;
            } else {
                if self.report_new {
                    let label = device.hostname.as_deref().unwrap_or(device.kind.as_str());
                    self.new_devices.push(format!("{label} · {}", device.ip));
                }
                self.devices.push(DeviceRow {
                    ip: device.ip.clone(),
                    mac: device.mac.clone(),
                    hostname: device.hostname.clone(),
                    vendor: device.vendor.clone(),
                    kind: device.kind.clone(),
                    services: device.services.clone(),
                    state: device.state.clone(),
                    online: device.online,
                    first_seen: now,
                    last_seen: now,
                    is_gateway: device.is_gateway,
                    is_self: device.is_self,
                });
            }
        }
        for row in &mut self.devices {
            if !seen.contains(&row.ip) {
                row.online = false;
            }
        }
        if let Some(gateway) = self
            .devices
            .iter()
            .find(|device| device.is_gateway && device.mac != "-")
        {
            if let Some(previous) = &self.gateway_mac
                && previous != &gateway.mac
            {
                self.spoof_alert = Some(format!(
                    "Gateway MAC changed: {} → {}. Possible ARP spoofing.",
                    previous, gateway.mac
                ));
            }
            self.gateway_mac = Some(gateway.mac.clone());
        }
        self.devices.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then(b.is_gateway.cmp(&a.is_gateway))
                .then(ip_num(&a.ip).cmp(&ip_num(&b.ip)))
        });
        self.save_history();
        self.report_new = true;
    }

    fn save_history(&self) {
        let dir = data_dir();
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let mut out = String::new();
        for device in &self.devices {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                device.ip,
                device.mac,
                device.first_seen,
                device.last_seen,
                device.hostname.as_deref().unwrap_or(""),
                device.vendor,
                device.kind
            ));
        }
        let _ = fs::write(dir.join("history.tsv"), out);
    }

    fn export_csv(&self) -> Option<PathBuf> {
        let dir = data_dir();
        fs::create_dir_all(&dir).ok()?;
        let path = dir.join("devices.csv");
        let mut out =
            String::from("ip,mac,hostname,vendor,kind,online,first_seen,last_seen,state\n");
        for device in &self.devices {
            out.push_str(&format!(
                "\"{}\",\"{}\",\"{}\",\"{}\",\"{}\",{},{},{},\"{}\"\n",
                device.ip,
                device.mac,
                device.hostname.as_deref().unwrap_or(""),
                device.vendor.replace('"', ""),
                device.kind,
                device.online,
                device.first_seen,
                device.last_seen,
                device.state
            ));
        }
        fs::write(&path, out).ok()?;
        Some(path)
    }

    fn speed_cards(&self, ui: &mut egui::Ui) {
        let (down, up) = total_rates(&self.snap);
        let total_down: u64 = self.snap.iface_totals.values().map(|v| v.0).sum();
        let total_up: u64 = self.snap.iface_totals.values().map(|v| v.1).sum();
        ui.columns(2, |cols| {
            speed_card(
                &mut cols[0],
                "download",
                down,
                ACCENT,
                &self.down_hist,
                self.peak_down,
                total_down,
            );
            speed_card(
                &mut cols[1],
                "upload",
                up,
                ACCENT2,
                &self.up_hist,
                self.peak_up,
                total_up,
            );
        });
    }

    fn stats_row(&self, ui: &mut egui::Ui) {
        let active = self.snap.dest_rates.len();
        let online = self.devices.iter().filter(|d| d.online).count();
        let known = self.devices.len();
        let uptime = self.started.elapsed().as_secs();
        ui.columns(3, |cols| {
            stat_card(
                &mut cols[0],
                "DEVICES ONLINE",
                online.to_string(),
                &format!("{known} known · active scan"),
            );
            stat_card(
                &mut cols[1],
                "ACTIVE DESTINATIONS",
                active.to_string(),
                "seen in the last interval",
            );
            stat_card(
                &mut cols[2],
                "SESSION",
                duration(uptime),
                &format!("{} interfaces", self.snap.iface_rates.len()),
            );
        });
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui
                .add(tab_widget("Traffic", self.tab == Tab::Traffic))
                .clicked()
            {
                self.tab = Tab::Traffic;
            }
            if ui
                .add(tab_widget("Devices", self.tab == Tab::Devices))
                .clicked()
            {
                self.tab = Tab::Devices;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ago = self.last_rx.elapsed().as_secs_f32();
                ui.label(
                    RichText::new(format!("updated {ago:.0}s ago"))
                        .size(11.0)
                        .color(MUTED),
                );
            });
        });
    }

    fn traffic_table(&self, ui: &mut egui::Ui) {
        let mut rows: Vec<(&DestKey, &Totals)> = self.snap.dest_rates.iter().collect();
        rows.sort_by_key(|(_, rate)| std::cmp::Reverse(rate.down + rate.up));
        let max_rate = rows
            .iter()
            .map(|(_, rate)| (rate.down + rate.up) as f64)
            .fold(0.0_f64, f64::max)
            .max(1.0);

        egui::Frame::new()
            .fill(CARD)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                table_header(ui, &["PROCESS", "REMOTE", "DOWN", "UP", "TOTAL"]);
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if rows.is_empty() {
                            ui.add_space(36.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("No TCP transfers in the last interval")
                                        .size(13.0)
                                        .color(MUTED),
                                );
                            });
                            ui.add_space(36.0);
                        }
                        for (idx, (dest, rate)) in rows.iter().take(40).enumerate() {
                            let total = self
                                .snap
                                .dest_totals
                                .get(*dest)
                                .cloned()
                                .unwrap_or_default();
                            conn_row(ui, dest, rate, &total, max_rate, idx);
                        }
                    });
            });
    }

    fn network_card(&self, ui: &mut egui::Ui) {
        let lan = self.lan.clone().unwrap_or_default();
        let gateway = self.devices.iter().find(|d| d.is_gateway);
        let gateway_vendor = gateway
            .map(|d| d.vendor.clone())
            .filter(|v| !v.is_empty() && v != "Unknown");
        let ssid = lan
            .ssid
            .clone()
            .unwrap_or_else(|| "wired network".to_string());
        let quality = lan.signal_quality().unwrap_or(0);
        let subnet = if lan.local_ip.is_empty() {
            "—".to_string()
        } else {
            lan.subnet()
        };

        egui::Frame::new()
            .fill(CARD)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.columns(4, |cols| {
                    let c = &mut cols[0];
                    c.label(RichText::new("NETWORK").size(10.0).color(MUTED));
                    c.label(
                        RichText::new(truncate(&ssid, 20))
                            .size(19.0)
                            .strong()
                            .color(TEXT),
                    );
                    c.label(
                        RichText::new(format!(
                            "{} · {}",
                            if lan.iface.is_empty() {
                                "—"
                            } else {
                                lan.iface.as_str()
                            },
                            subnet.as_str()
                        ))
                        .size(10.5)
                        .color(MUTED),
                    );

                    let c = &mut cols[1];
                    c.label(RichText::new("SIGNAL").size(10.0).color(MUTED));
                    match lan.signal_dbm {
                        Some(dbm) => {
                            c.label(
                                RichText::new(format!("{dbm} dBm"))
                                    .size(19.0)
                                    .strong()
                                    .color(if quality >= 60 { ACCENT } else { WARN }),
                            );
                            c.horizontal(|ui| {
                                signal_bars(ui, quality);
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!(
                                        "{}% · {}",
                                        quality,
                                        quality_word(quality)
                                    ))
                                    .size(10.0)
                                    .color(MUTED),
                                );
                            });
                            if self.signal_hist.len() > 8 {
                                c.add_space(2.0);
                                sparkline(c, &self.signal_hist, ACCENT, 18.0);
                            }
                        }
                        None => {
                            c.label(RichText::new("—").size(19.0).color(MUTED));
                            c.label(RichText::new("no wireless info").size(10.0).color(MUTED));
                        }
                    }

                    let c = &mut cols[2];
                    c.label(RichText::new("GATEWAY").size(10.0).color(MUTED));
                    match lan.gateway.as_deref() {
                        Some(gateway) => {
                            c.add(egui::Hyperlink::from_label_and_url(
                                RichText::new(gateway).size(17.0).monospace().color(TEXT),
                                format!("http://{gateway}"),
                            ))
                            .on_hover_text("open router admin page");
                        }
                        None => {
                            c.label(RichText::new("—").size(17.0).color(MUTED));
                        }
                    }
                    c.label(
                        RichText::new(match &gateway_vendor {
                            Some(vendor) => truncate(vendor, 24),
                            None => "router / default route".to_string(),
                        })
                        .size(10.5)
                        .color(MUTED),
                    );

                    let c = &mut cols[3];
                    c.label(RichText::new("DNS").size(10.0).color(MUTED));
                    c.label(
                        RichText::new(lan.dns.first().map(String::as_str).unwrap_or("—"))
                            .size(17.0)
                            .monospace()
                            .color(TEXT),
                    );
                    c.label(
                        RichText::new(format!("{} upstream", lan.dns.len()))
                            .size(10.5)
                            .color(MUTED),
                    );
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let mut details = Vec::new();
                    if let Some(channel) = lan.channel {
                        details.push(format!("CH {channel}"));
                    }
                    if lan.channel_aps > 1 {
                        details.push(format!("{} APs on channel", lan.channel_aps));
                    }
                    if let Some(freq) = lan.freq_mhz {
                        details.push(format!("{:.1} GHz", freq as f32 / 1000.0));
                    }
                    if let Some(security) = &lan.security {
                        details.push(security.clone());
                    }
                    if let Some(rate) = &lan.rate {
                        details.push(rate.clone());
                    }
                    let details = if details.is_empty() {
                        "no channel info".to_string()
                    } else {
                        details.join(" · ")
                    };
                    let mut label = ui.label(RichText::new(details).size(10.5).color(MUTED));
                    if let Some(bssid) = &lan.bssid {
                        label = label.on_hover_text(format!("BSSID {bssid}"));
                    }
                    let _ = label;

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (rtt, jitter, loss) = rtt_stats(&self.rtt_hist);
                        let (text, color) = match rtt {
                            Some(value) if loss == 0 => (
                                format!("RTT {value:.0} ms · jitter {jitter:.1} ms · loss 0%"),
                                if value > 50.0 { WARN } else { ACCENT },
                            ),
                            Some(value) => (
                                format!("RTT {value:.0} ms · jitter {jitter:.1} ms · loss {loss}%"),
                                WARN,
                            ),
                            None => ("RTT — · waiting for probe".to_string(), MUTED),
                        };
                        let internet = self
                            .inet_hist
                            .back()
                            .copied()
                            .flatten()
                            .map(|value| format!("internet RTT {value:.0} ms to 1.1.1.1"))
                            .unwrap_or_else(|| "internet probe pending".to_string());
                        ui.label(RichText::new(text).size(10.5).color(color))
                            .on_hover_text(internet);
                    });
                });
            });
    }

    fn online_count(&self) -> usize {
        self.devices.iter().filter(|d| d.online).count()
    }

    fn scan_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("CONNECTED DEVICES")
                    .size(11.0)
                    .strong()
                    .color(TEXT),
            );
            ui.label(
                RichText::new(format!(
                    "{} online / {} known",
                    self.online_count(),
                    self.devices.len()
                ))
                .size(11.0)
                .color(MUTED),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button =
                    egui::Button::new(RichText::new("SCAN NOW").size(11.0).strong().color(BG))
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(14))
                        .min_size(egui::vec2(104.0, 28.0));
                if ui.add_enabled(!self.scanning, button).clicked() {
                    let _ = self.scan_tx.send(());
                    self.scanning = true;
                }
                let export = egui::Button::new(RichText::new("EXPORT").size(10.5).color(TEXT))
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(CornerRadius::same(12))
                    .min_size(egui::vec2(76.0, 28.0));
                if ui.add(export).clicked()
                    && let Some(path) = self.export_csv()
                {
                    self.status = Some((format!("saved {}", path.display()), Instant::now()));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .hint_text("filter name / IP / MAC")
                        .desired_width(168.0)
                        .text_color(TEXT)
                        .margin(Margin::symmetric(8, 5)),
                );
                if self.scanning {
                    ui.spinner();
                    ui.label(RichText::new("scanning…").size(11.0).color(MUTED));
                } else if let Some(last) = self.last_scan {
                    ui.label(
                        RichText::new(format!("scanned {} · auto 25s", ago_instant(last)))
                            .size(10.5)
                            .color(MUTED),
                    );
                }
            });
        });
        if let Some((message, at)) = &self.status
            && at.elapsed() < Duration::from_secs(6)
        {
            ui.add_space(2.0);
            ui.label(RichText::new(message).size(10.0).color(ACCENT));
        }
    }

    fn device_list(&self, ui: &mut egui::Ui) {
        let query = self.query.trim().to_lowercase();
        egui::Frame::new()
            .fill(CARD)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::same(16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                device_header(ui);
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let rows: Vec<&DeviceRow> = self
                            .devices
                            .iter()
                            .filter(|device| device_matches(device, &query))
                            .collect();
                        if rows.is_empty() {
                            ui.add_space(30.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(if query.is_empty() {
                                        "Probing the local network…".to_string()
                                    } else {
                                        format!("Nothing matches \"{query}\"")
                                    })
                                    .size(13.0)
                                    .color(MUTED),
                                );
                            });
                            ui.add_space(30.0);
                        }
                        for (idx, device) in rows.iter().enumerate() {
                            device_row(ui, device, idx);
                        }
                    });
            });
    }

    fn alerts(&mut self, ui: &mut egui::Ui) {
        if let Some(message) = self.spoof_alert.clone() {
            if alert_banner(ui, &message, WARN) {
                self.spoof_alert = None;
            }
            ui.add_space(8.0);
        } else if !self.new_devices.is_empty() {
            let preview: Vec<String> = self.new_devices.iter().take(3).cloned().collect();
            let mut text = format!("New on the network: {}", preview.join(" · "));
            if self.new_devices.len() > 3 {
                text.push_str(&format!(" (+{})", self.new_devices.len() - 3));
            }
            if alert_banner(ui, &text, ACCENT2) {
                self.new_devices.clear();
            }
            ui.add_space(8.0);
        }
    }

    fn devices_view(&mut self, ui: &mut egui::Ui) {
        self.alerts(ui);
        self.network_card(ui);
        ui.add_space(10.0);
        self.scan_toolbar(ui);
        ui.add_space(8.0);
        self.device_list(ui);
    }
}

impl eframe::App for WifitopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(snap) = self.rx.try_recv() {
            let (down, up) = total_rates(&snap);
            push_hist(&mut self.down_hist, down);
            push_hist(&mut self.up_hist, up);
            self.peak_down = self.peak_down.max(down);
            self.peak_up = self.peak_up.max(up);
            self.snap = snap;
            self.last_rx = Instant::now();
        }
        while let Ok(sample) = self.probe_rx.try_recv() {
            if let Some(signal) = sample.signal {
                self.signal_hist.push_back(signal as f64);
                if self.signal_hist.len() > 120 {
                    self.signal_hist.pop_front();
                }
            }
            self.rtt_hist.push_back(sample.gateway);
            if self.rtt_hist.len() > 30 {
                self.rtt_hist.pop_front();
            }
            self.inet_hist.push_back(sample.internet);
            if self.inet_hist.len() > 30 {
                self.inet_hist.pop_front();
            }
        }
        while let Ok(event) = self.scan_rx.try_recv() {
            match event {
                ScanEvent::Started => {
                    self.scanning = true;
                    self.new_devices.clear();
                }
                ScanEvent::Done(lan, devices) => {
                    self.merge_devices(devices);
                    self.lan = Some(*lan);
                    self.scanning = false;
                    self.last_scan = Some(Instant::now());
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(200));

        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(22, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 5.0, ACCENT);
                    ui.add_space(8.0);
                    ui.label(RichText::new("wifitop").size(20.0).strong().color(TEXT));
                    ui.add_space(2.0);
                    ui.label(RichText::new("LAN cockpit").size(11.0).color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let iface = self
                            .lan
                            .as_ref()
                            .map(|l| l.iface.clone())
                            .filter(|v| !v.is_empty())
                            .or_else(|| self.snap.iface_rates.keys().next().cloned())
                            .unwrap_or_else(|| "—".to_string());
                        egui::Frame::new()
                            .fill(CARD)
                            .corner_radius(CornerRadius::same(20))
                            .inner_margin(Margin::symmetric(12, 5))
                            .show(ui, |ui| {
                                ui.label(RichText::new(iface).monospace().size(12.0).color(ACCENT));
                            });
                        ui.add_space(8.0);
                        let t = ctx.input(|i| i.time) as f32;
                        let pulse = 0.55 + 0.45 * (t * 2.0).sin().abs();
                        ui.label(
                            RichText::new("LIVE")
                                .size(11.0)
                                .strong()
                                .color(ACCENT.gamma_multiply(pulse)),
                        );
                    });
                });
            });

        egui::TopBottomPanel::bottom("footer")
            .frame(
                egui::Frame::new()
                    .fill(PANEL)
                    .inner_margin(Margin::symmetric(22, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ss + /proc/net/dev  ·  LAN scan 25 s  ·  v0.3.0")
                            .size(10.5)
                            .color(MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new("TCP accounting · neighbour + probe discovery")
                                .size(10.5)
                                .color(MUTED),
                        );
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(22, 18)),
            )
            .show(ctx, |ui| {
                if self.tab == Tab::Traffic {
                    self.speed_cards(ui);
                    ui.add_space(12.0);
                    self.stats_row(ui);
                    ui.add_space(16.0);
                }
                self.tab_bar(ui);
                ui.add_space(10.0);
                match self.tab {
                    Tab::Traffic => self.traffic_table(ui),
                    Tab::Devices => self.devices_view(ui),
                }
            });
    }
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (name, path) in [
        ("dejavu", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
        (
            "dejavu-mono",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        ),
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_string(), FontData::from_owned(bytes).into());
        }
    }
    if fonts.font_data.contains_key("dejavu") {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "dejavu".to_string());
    }
    if fonts.font_data.contains_key("dejavu-mono") {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "dejavu-mono".to_string());
    }
    ctx.set_fonts(fonts);
}

fn install_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = BG;
    style.visuals.window_fill = CARD;
    style.visuals.extreme_bg_color = PANEL;
    style.visuals.faint_bg_color = CARD;
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    ctx.set_style(style);
}

fn speed_card(
    ui: &mut egui::Ui,
    label: &str,
    value: f64,
    color: Color32,
    hist: &VecDeque<f64>,
    peak: f64,
    total: u64,
) {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(label.to_uppercase()).size(10.5).color(MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("peak {}", human(peak, true)))
                            .size(10.5)
                            .color(MUTED),
                    );
                });
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(human(value, true))
                    .size(34.0)
                    .strong()
                    .color(color),
            );
            ui.add_space(6.0);
            sparkline(ui, hist, color, 58.0);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("session").size(10.5).color(MUTED));
                ui.label(
                    RichText::new(human(total as f64, false))
                        .size(11.5)
                        .color(TEXT),
                );
            });
        });
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: String, sub: &str) {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(label).size(10.0).color(MUTED));
            ui.label(RichText::new(value).size(21.0).strong().color(TEXT));
            ui.label(RichText::new(sub).size(10.0).color(MUTED));
        });
}

fn signal_bars(ui: &mut egui::Ui, quality: u8) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(46.0, 16.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let active = ((quality as f32 / 100.0) * 4.0).ceil().max(1.0) as usize;
    for idx in 0..4 {
        let height = 4.0 + idx as f32 * 3.5;
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + idx as f32 * 10.0, rect.bottom() - height),
            egui::vec2(6.0, height),
        );
        let color = if idx < active { ACCENT } else { BORDER };
        painter.rect_filled(bar, CornerRadius::same(2), color);
    }
}

fn quality_word(quality: u8) -> &'static str {
    if quality >= 80 {
        "excellent"
    } else if quality >= 60 {
        "good"
    } else if quality >= 40 {
        "fair"
    } else {
        "weak"
    }
}

fn sparkline(ui: &mut egui::Ui, values: &VecDeque<f64>, color: Color32, height: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(10), PANEL);
    if values.len() < 2 {
        painter.line_segment(
            [rect.left_center(), rect.right_center()],
            Stroke::new(1.0_f32, color.gamma_multiply(0.18)),
        );
        return;
    }
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    let last = (values.len() - 1) as f32;
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(idx, value)| {
            let x = rect.left() + 4.0 + (rect.width() - 8.0) * (idx as f32 / last);
            let norm = if span < 0.5 {
                0.5
            } else {
                (value - min) / span
            };
            let y = rect.bottom() - 4.0 - (rect.height() - 8.0) * norm as f32;
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(
        points.clone(),
        Stroke::new(6.0_f32, color.gamma_multiply(0.10)),
    ));
    painter.add(egui::Shape::line(
        points.clone(),
        Stroke::new(2.0_f32, color),
    ));
    if let Some(tip) = points.last() {
        painter.circle_filled(*tip, 3.0, color);
    }
}

fn tab_widget(label: &str, selected: bool) -> egui::Button<'static> {
    egui::Button::new(RichText::new(label).size(12.5).strong().color(if selected {
        BG
    } else {
        MUTED
    }))
    .fill(if selected { ACCENT } else { CARD })
    .corner_radius(CornerRadius::same(14))
    .min_size(egui::vec2(86.0, 30.0))
}

fn table_header(ui: &mut egui::Ui, labels: &[&str; 5]) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let left = rect.left() + 12.0;
    let right = rect.right() - 12.0;
    let font = FontId::proportional(10.0);
    painter.text(
        egui::pos2(left, rect.center().y),
        Align2::LEFT_CENTER,
        labels[0],
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(left + 178.0, rect.center().y),
        Align2::LEFT_CENTER,
        labels[1],
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(right - 216.0, rect.center().y),
        Align2::RIGHT_CENTER,
        labels[2],
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(right - 118.0, rect.center().y),
        Align2::RIGHT_CENTER,
        labels[3],
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(right, rect.center().y),
        Align2::RIGHT_CENTER,
        labels[4],
        font,
        MUTED,
    );
}

fn device_header(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let left = rect.left() + 12.0;
    let right = rect.right() - 12.0;
    let font = FontId::proportional(10.0);
    painter.text(
        egui::pos2(left + 24.0, rect.center().y),
        Align2::LEFT_CENTER,
        "DEVICE",
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(left + 330.0, rect.center().y),
        Align2::LEFT_CENTER,
        "IP",
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(left + 452.0, rect.center().y),
        Align2::LEFT_CENTER,
        "MAC",
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(left + 610.0, rect.center().y),
        Align2::LEFT_CENTER,
        "VENDOR",
        font.clone(),
        MUTED,
    );
    painter.text(
        egui::pos2(right, rect.center().y),
        Align2::RIGHT_CENTER,
        "LAST SEEN",
        font,
        MUTED,
    );
}

fn device_row(ui: &mut egui::Ui, device: &DeviceRow, idx: usize) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_H),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    if idx.is_multiple_of(2) {
        painter.rect_filled(rect, CornerRadius::same(8), PANEL);
    }
    if response.hovered() {
        painter.rect_filled(
            rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 8),
        );
    }
    let left = rect.left() + 12.0;
    let right = rect.right() - 12.0;
    let cy = rect.center().y;
    let status = if device.online { ACCENT } else { OFFLINE };

    painter.circle_filled(egui::pos2(left + 6.0, cy), 4.0, status);
    if device.online {
        painter.circle_stroke(
            egui::pos2(left + 6.0, cy),
            7.0,
            Stroke::new(1.0_f32, status.gamma_multiply(0.35)),
        );
    }

    let host = device
        .hostname
        .as_deref()
        .map(|name| {
            if name == "_gateway" {
                "router"
            } else {
                strip_local(name)
            }
        })
        .filter(|v| !v.is_empty())
        .or_else(|| {
            if device.kind != "device" {
                Some(device.kind.as_str())
            } else if device.vendor != "Unknown" {
                Some(device.vendor.as_str())
            } else {
                None
            }
        })
        .unwrap_or("unknown device");
    let host_color = if device.online { TEXT } else { MUTED };
    let host_pos = egui::pos2(left + 24.0, cy);
    let host_rect = painter.text(
        host_pos,
        Align2::LEFT_CENTER,
        truncate(host, 30),
        FontId::proportional(13.0),
        host_color,
    );
    let mut badge_x = host_rect.right() + 8.0;
    if device.is_gateway {
        badge(&painter, badge_x, cy, "GW", ACCENT);
        badge_x += 30.0;
    }
    if device.is_self {
        badge(&painter, badge_x, cy, "PC", ACCENT2);
    }

    painter.text(
        egui::pos2(left + 330.0, cy),
        Align2::LEFT_CENTER,
        &device.ip,
        FontId::monospace(12.5),
        if device.online { TEXT } else { MUTED },
    );
    painter.text(
        egui::pos2(left + 452.0, cy),
        Align2::LEFT_CENTER,
        &device.mac,
        FontId::monospace(11.5),
        MUTED,
    );
    painter.text(
        egui::pos2(left + 610.0, cy),
        Align2::LEFT_CENTER,
        truncate(&device.vendor, 26),
        FontId::proportional(11.5),
        MUTED,
    );
    let (seen, seen_color) = if device.online {
        ("online".to_string(), ACCENT)
    } else {
        (ago_ts(device.last_seen), MUTED)
    };
    painter.text(
        egui::pos2(right, cy),
        Align2::RIGHT_CENTER,
        seen,
        FontId::proportional(10.5),
        seen_color,
    );

    response.on_hover_ui(|ui| {
        ui.label(RichText::new(truncate(host, 40)).strong().color(TEXT));
        ui.label(
            RichText::new(format!("{}  ·  {}", device.ip, device.mac))
                .monospace()
                .size(11.0)
                .color(MUTED),
        );
        ui.label(
            RichText::new(if device.vendor.is_empty() {
                "vendor unknown"
            } else {
                device.vendor.as_str()
            })
            .size(11.0)
            .color(MUTED),
        );
        ui.label(
            RichText::new(format!("type: {}", device.kind))
                .size(11.0)
                .color(MUTED),
        );
        if !device.services.is_empty() {
            ui.label(
                RichText::new(format!("services: {}", device.services.join(", ")))
                    .size(10.5)
                    .color(MUTED),
            );
        }
        ui.separator();
        ui.label(format!("state: {}", device.state));
        ui.label(format!("first seen: {}", ago_ts(device.first_seen)));
        ui.label(format!("last seen: {}", ago_ts(device.last_seen)));
        if let Some(name) = &device.hostname {
            ui.label(RichText::new(name).monospace().size(10.5).color(MUTED));
        }
    });
}

fn badge(painter: &egui::Painter, x: f32, cy: f32, text: &str, color: Color32) {
    let rect = egui::Rect::from_min_size(egui::pos2(x, cy - 8.0), egui::vec2(24.0, 16.0));
    painter.rect_filled(rect, CornerRadius::same(5), color.gamma_multiply(0.16));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        FontId::proportional(9.0),
        color,
    );
}

fn conn_row(
    ui: &mut egui::Ui,
    dest: &DestKey,
    rate: &Totals,
    total: &Totals,
    max_rate: f64,
    idx: usize,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_H),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    if idx.is_multiple_of(2) {
        painter.rect_filled(rect, CornerRadius::same(8), PANEL);
    }
    if response.hovered() {
        painter.rect_filled(
            rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 8),
        );
    }
    let left = rect.left() + 12.0;
    let right = rect.right() - 12.0;
    let cy = rect.center().y;

    painter.text(
        egui::pos2(left, cy),
        Align2::LEFT_CENTER,
        truncate(&dest.comm, 18),
        FontId::proportional(13.0),
        TEXT,
    );
    painter.text(
        egui::pos2(left + 178.0, cy),
        Align2::LEFT_CENTER,
        truncate(&format!("{}:{}", dest.host, dest.port), 26),
        FontId::monospace(12.0),
        MUTED,
    );
    painter.text(
        egui::pos2(right - 216.0, cy),
        Align2::RIGHT_CENTER,
        human(rate.down as f64, true),
        FontId::monospace(12.0),
        ACCENT,
    );
    painter.text(
        egui::pos2(right - 118.0, cy),
        Align2::RIGHT_CENTER,
        human(rate.up as f64, true),
        FontId::monospace(12.0),
        ACCENT2,
    );
    painter.text(
        egui::pos2(right, cy),
        Align2::RIGHT_CENTER,
        human(total.sum() as f64, false),
        FontId::monospace(12.0),
        TEXT,
    );
    let share = ((rate.down + rate.up) as f64 / max_rate) as f32;
    let bar = egui::Rect::from_min_size(
        egui::pos2(left, rect.bottom() - 3.0),
        egui::vec2((rect.width() - 24.0) * share, 2.0),
    );
    painter.rect_filled(bar, CornerRadius::same(1), ACCENT.gamma_multiply(0.35));

    response.on_hover_ui(|ui| {
        ui.label(
            RichText::new(format!("{}  (pid {})", dest.comm, dest.pid.unwrap_or(0)))
                .strong()
                .color(TEXT),
        );
        ui.label(
            RichText::new(format!("{}  {}:{}", dest.netid, dest.host, dest.port))
                .monospace()
                .size(11.0)
                .color(MUTED),
        );
        ui.separator();
        ui.label(format!(
            "session: ↓ {}  ↑ {}",
            human(total.down as f64, false),
            human(total.up as f64, false)
        ));
        ui.label(format!(
            "current: ↓ {}  ↑ {}",
            human(rate.down as f64, true),
            human(rate.up as f64, true)
        ));
    });
}

fn total_rates(snap: &Snapshot) -> (f64, f64) {
    snap.iface_rates
        .values()
        .fold((0.0, 0.0), |(down, up), (d, u)| (down + d, up + u))
}

fn push_hist(hist: &mut VecDeque<f64>, value: f64) {
    hist.push_back(value);
    while hist.len() > 90 {
        hist.pop_front();
    }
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

fn duration(secs: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs / 60) % 60,
        secs % 60
    )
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

fn strip_local(name: &str) -> &str {
    name.strip_suffix(".local").unwrap_or(name)
}

fn ago_instant(instant: Instant) -> String {
    let secs = instant.elapsed().as_secs();
    if secs < 2 {
        "now".to_string()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3600)
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn ago_ts(timestamp: u64) -> String {
    let secs = now_unix().saturating_sub(timestamp);
    if secs < 2 {
        "now".to_string()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3600)
    }
}

fn data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".local/share/wifitop"))
        .unwrap_or_else(|| PathBuf::from(".wifitop"))
}

fn history_path() -> PathBuf {
    data_dir().join("history.tsv")
}

fn load_history() -> Vec<DeviceRow> {
    let Ok(text) = fs::read_to_string(history_path()) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 7 {
                return None;
            }
            Some(DeviceRow {
                ip: fields[0].to_string(),
                mac: fields[1].to_string(),
                hostname: (!fields[4].is_empty()).then(|| fields[4].to_string()),
                vendor: fields[5].to_string(),
                kind: fields[6].to_string(),
                services: Vec::new(),
                state: "KNOWN".to_string(),
                online: false,
                first_seen: fields[2].parse().ok()?,
                last_seen: fields[3].parse().ok()?,
                is_gateway: false,
                is_self: false,
            })
        })
        .collect()
}

fn device_matches(device: &DeviceRow, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {} {} {}",
        device.ip,
        device.mac,
        device.hostname.as_deref().unwrap_or(""),
        device.vendor,
        device.kind,
        device.services.join(" ")
    );
    haystack.to_lowercase().contains(query)
}

fn tcp_rtt(ip: &str, port: u16) -> Option<f32> {
    let address: SocketAddr = format!("{ip}:{port}").parse().ok()?;
    let started = Instant::now();
    match TcpStream::connect_timeout(&address, Duration::from_millis(400)) {
        Ok(_) => Some(started.elapsed().as_secs_f32() * 1000.0),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
            Some(started.elapsed().as_secs_f32() * 1000.0)
        }
        Err(_) => None,
    }
}

fn rtt_stats(history: &VecDeque<Option<f32>>) -> (Option<f32>, f32, u32) {
    if history.is_empty() {
        return (None, 0.0, 0);
    }
    let values: Vec<f32> = history.iter().flatten().copied().collect();
    let last = history.back().copied().flatten();
    if values.is_empty() {
        return (None, 0.0, 100);
    }
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let jitter = (values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f32>()
        / values.len() as f32)
        .sqrt();
    let loss =
        (history.iter().filter(|value| value.is_none()).count() * 100 / history.len()) as u32;
    (last, jitter, loss)
}

fn alert_banner(ui: &mut egui::Ui, text: &str, color: Color32) -> bool {
    let mut dismiss = false;
    egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.35)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("!").size(13.0).strong().color(color));
                ui.label(RichText::new(text).size(11.0).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("DISMISS").size(9.5).color(color))
                                .frame(false),
                        )
                        .clicked()
                    {
                        dismiss = true;
                    }
                });
            });
        });
    dismiss
}

fn ip_num(ip: &str) -> u32 {
    ip.parse::<std::net::Ipv4Addr>()
        .map(u32::from)
        .unwrap_or(u32::MAX)
}
