<p align="center">
  <img src="assets/logo.svg" width="88" alt="wifitop logo">
</p>

<h1 align="center">wifitop</h1>

<p align="center">
  <b>LAN cockpit для Linux.</b><br>
  Живой трафик. Все устройства сети. Типы по mDNS. История и алерты.<br>
  Один бинарник. Без root. Без облака.
</p>

<p align="center">
  <a href="https://github.com/chiperdm/wifitop/actions/workflows/ci.yml"><img src="https://github.com/chiperdm/wifitop/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/chiperdm/wifitop/releases"><img src="https://img.shields.io/github/v/release/chiperdm/wifitop?style=flat-square&color=3DDC97" alt="Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3DDC97?style=flat-square" alt="MIT"></a>
  <img src="https://img.shields.io/badge/rust-2024-8B7CF6?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024">
  <img src="https://img.shields.io/badge/platform-Linux-0B0F14?style=flat-square&logo=linux&logoColor=white" alt="Linux">
  <img src="https://img.shields.io/badge/root-not_required-3DDC97?style=flat-square" alt="No root">
  <img src="https://img.shields.io/badge/GUI-egui-8B7CF6?style=flat-square" alt="egui">
</p>

---

> **wifitop** — это `top` для Wi-Fi и локальная админ-панель в одном окне:
> видно, какие процессы и куда гонят трафик, кто есть в сети, чем является
> каждое устройство и когда оно появлялось. Всё считается на твоей машине —
> без логина в роутер, облака и телеметрии.

<p align="center">
  <img src="screenshot-devices.png" width="920" alt="wifitop — Devices">
  <br>
  <sub><b>Devices</b> — сеть, сигнал, RTT, типы устройств и история</sub>
</p>

## ✨ Что умеет

| | |
|---|---|
| 📡 **Live-трафик** | download/upload по интерфейсу, по каждому TCP-направлению и процессу |
| 🖥 **LAN-cockpit** | все устройства: IP, MAC, вендор, имя, тип, mDNS-сервисы, online/offline |
| 🧠 **Типы по mDNS** | phone, tv, printer, nas, speaker, server, smart home — без ручной разметки |
| 🕓 **История** | первый и последний визит, серые «пропавшие», всё переживает перезапуск |
| 🚨 **Алерты** | новое устройство и смена MAC шлюза — возможный ARP-spoof |
| 🔎 **Поиск** | по имени, IP, MAC, типу и сервису |
| 📤 **Экспорт** | CSV одной кнопкой |
| 📶 **Wi-Fi детали** | канал, диапазон, WPA2/WPA3, скорость линка, график сигнала |
| ⚡ **RTT** | задержка до шлюза, джиттер и потери по TCP-пробам |
| 🖱 **CLI + GUI** | `wifitop` для терминала, `wifitop-gui` для глаз |

### Почему это удобно

- **Ноль установки сверху.** Один Rust-бинарник, без демонов, сервисов и базы данных.
- **Не нужен root.** Сокеты читаются через `ss`, интерфейс — через `/proc/net/dev`,
  устройства — через ARP и лёгкий TCP-проба. `sudo` нужен только чтобы видеть
  процессы других пользователей.
- **Ничего не улетает наружу.** Нет аккаунта, облака, аналитики и скрытых запросов.
- **Понятно с первого экрана.** Тёмный интерфейс, крупные цифры, живые графики
  и никакой простыни из метрик.

## 🚀 Быстрый старт

Нужен Linux с X11 (на Wayland работает через XWayland), **стабильный Rust**
(edition 2024) и заголовки X11 для GUI.

```bash
# Ubuntu / Debian
sudo apt install build-essential pkg-config libx11-dev libxkbcommon-dev \
  libxcursor-dev libxi-dev libxrandr-dev libgl1-mesa-dev

git clone https://github.com/chiperdm/wifitop.git
cd wifitop
cargo build --release --features gui
./target/release/wifitop-gui
```

Только CLI — без eframe и X11-зависимостей:

```bash
cargo build --release
./target/release/wifitop
```

Arch / Manjaro:

```bash
sudo pacman -S --needed base-devel libx11 libxkbcommon libxcursor libxi libxrandr mesa
```

Ярлык в меню приложений:

```bash
install -Dm755 target/release/wifitop-gui ~/.local/bin/wifitop-gui
install -Dm644 packaging/wifitop.desktop ~/.local/share/applications/wifitop.desktop
```

## 🖥 CLI

```bash
wifitop                     # живая таблица, обновление раз в секунду
wifitop --once              # один снимок и выход
wifitop --json              # JSONL для скриптов
wifitop --scan              # найти устройства в LAN и выйти
wifitop --scan --json       # тот же скан, но машиночитаемо
wifitop --log ~/wifi.csv    # писать историю трафика в CSV
sudo wifitop                # видеть процессы других пользователей
```

| флаг | смысл |
|---|---|
| `--interval <ms>` | период опроса, по умолчанию `1000` |
| `--iface <name>` | конкретный интерфейс, можно несколько |
| `--once` | один снимок |
| `--scan` | обнаружить устройства в LAN и выйти |
| `--json` | JSON / JSONL вместо таблицы |
| `--log <path>` | дописывать CSV с трафиком по направлениям |

Пример скана:

```text
$ wifitop --scan
wifitop scan  wlp4s0  Darumen_5G
local 192.168.0.107/24   gateway 192.168.0.1   dns 192.168.0.1
signal -43 dBm (~94%) · ch 40 · WPA2 · 405 Mbit/s
online: 7/7

  IP              MAC               TYPE         VENDOR                       HOST
  192.168.0.1     ec:75:0c:59:5e:2b router       Unknown                      _gateway [gateway]
  192.168.0.107   90:e8:68:d6:39:43 computer     AzureWave Technology Inc.    Asus [this host]
  192.168.0.101   9a:dc:2e:19:65:45 phone        Private MAC                  Android_4GNWL7LD.local
  192.168.0.103   24:e8:53:45:7e:44 device       LG Innotek                   -
```

## 📸 Скриншоты

<p align="center">
  <img src="screenshot-traffic.png" width="920" alt="wifitop — Traffic">
  <br>
  <sub><b>Traffic</b> — live-скорость, пики и активные направления</sub>
</p>

## ⚙️ Как это работает

```mermaid
flowchart LR
    dev["/proc/net/dev"] --> sampler["sampler"]
    ss["ss -tinup"] --> sampler
    probe["TCP probe :9 / :80"] --> lan["LAN scanner"]
    neigh["ip neigh"] --> lan
    avahi["avahi-browse"] --> lan
    oui["OUI vendor DB"] --> lan
    sampler --> cli["CLI"]
    sampler --> gui["egui GUI"]
    lan --> gui
```

- **Интерфейс:** точные rx/tx-байты из `/proc/net/dev` — включая UDP и чужой трафик.
- **Направления:** разница `bytes_sent` / `bytes_received` по каждому TCP-сокету
  между опросами `ss -tinup`; закрывшиеся сокеты теряют только последний интервал.
- **LAN:** параллельный TCP-проба портов 9 и 80 по /24 — 48 потоков по 250 мс на
  порт; `ConnectionRefused` тоже считается признаком живого устройства. Плюс `ip neigh`.
- **Имена и типы:** `avahi-resolve` и `avahi-browse -artp`; вендор — по OUI из
  `/usr/share/ieee-data/oui.txt`; шлюз — из таблицы маршрутизации.
- **RTT:** TCP-коннект к шлюзу и `1.1.1.1:443` раз в 2 секунды; без ICMP и root.
- **История:** обычный TSV в `~/.local/share/wifitop/history.tsv`; экспорт — в
  `~/.local/share/wifitop/devices.csv`.

## 🧭 Требования

- Linux, X11 или XWayland для GUI.
- Rust stable (edition 2024).
- `iproute2` — для `ss` и `ip` (есть почти везде).
- `avahi-utils` — опционально: имена и mDNS-типы устройств.
- `ieee-data` — опционально: вендоры по MAC; без него будет `Unknown`.

## 🚧 Ограничения

- **UDP/QUIC** (YouTube, часть Chrome) виден только в общих счётчиках интерфейса,
  но не в разбивке по адресам: это TCP-сокеты, а не пакетный сниффер.
- **Чужие процессы** видны только под `sudo`; без root — только свои.
- **Спящие телефоны**, клиентская изоляция на роутере и устройства за личным
  файрволом могут не отвечать на пробу.
- **MAC-рандомизация** скрывает вендора; тип устройства — эвристика по mDNS,
  имени и вендору, а не железная гарантия.
- **Смена MAC шлюза** — предупреждение по ARP, а не полноценный IDS; при замене
  роутера возможно ложное срабатывание.
- **Трафик по каждому устройству LAN** с клиента не посчитать: для этого нужно
  быть роутером. Своя машина учитывается полностью.
- **Пароли Wi-Fi не подбираются**, в роутер утилита не логинится; клик по шлюзу
  просто открывает его страницу в браузере.
- История хранится в открытом виде в домашней папке — это список устройств,
  не секреты, но и не шифр.

## 🔒 Приватность

wifitop не отправляет данные наружу, не требует аккаунта и не устанавливает
фоновых сервисов. Единственные записи на диске — история устройств и CSV,
которые ты создаёшь сам. Запускай утилиту только в своей сети и не используй
её для доступа к чужим устройствам.

## 🗺 Roadmap

- [x] CLI + egui-панель
- [x] mDNS-типы, история, поиск, CSV-экспорт
- [x] алерты новых устройств и смены MAC шлюза
- [x] канал, шифрование, скорость линка, RTT/джиттер/потери, график сигнала
- [ ] AF_PACKET-сниффер для UDP/QUIC (нужен root/CAP_NET_RAW)
- [ ] трей-иконка и автозапуск
- [ ] светлая тема и настройка порогов алертов
- [ ] SQLite-история и Prometheus-метрики
- [ ] пакеты `.deb` / AppImage

## 🤝 Участие

Issues и pull request-ы приветствуются. Перед PR:

```bash
cargo fmt --all --check
cargo build --release
cargo build --release --features gui
```

## 📄 Лицензия

MIT. См. [LICENSE](LICENSE).

<div align="center">
  <sub>Сделано <a href="https://github.com/chiperdm">Darumen</a> · Rust + egui · 2026</sub>
</div>
