# WeatherDeck

Terminal weather console with live radar, source cross-checks, and an ESP32 bedside display on the Freenove FNK0103 board.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-edition%202021-orange.svg?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Release](https://img.shields.io/github/v/release/CanadianCowboy/weatherdeck)](https://github.com/CanadianCowboy/weatherdeck/releases)
[![Platform: Linux](https://img.shields.io/badge/platform-Linux-lightgrey.svg?logo=linux&logoColor=black)](#build-and-run)

## What it is

WeatherDeck is a weather app that runs in two places. In the terminal it is a full-screen, mouse-and-keyboard weather console with a tactical field-console look. On the desk it is a bedside display: an ESP32 board with a 2.8 inch touch screen that pulls weather and radar frames from WeatherDeck on your local network.

The app uses free, key-less public weather services. Official sources come first: Environment and Climate Change Canada (ECCC) and the US National Weather Service (NWS). Open-Meteo and RainViewer are always fetched as a second source for field-by-field cross-checks and as fallback. There is no chat UI, no API key to sign up for, and no paid service. When the network drops, the app keeps showing the last good cached data.

The release name is WeatherDeck. The built command is `weather-tui`, the original project name. The current version is `0.0.1`.

## Features

- **NOW**: current conditions on the Dashboard. It shows temperature, feels like, wind and gusts, humidity, dew point, pressure and pressure trend, visibility, UV index, AQHI (Canada), sunrise, sunset, day length, moon phase, and the last good data time.
- **RADAR**: a live radar scope over an offline map underlay with coastlines, borders, lakes, cities, major roads (denser at closer zoom) and terrain hillshade, plus range rings, a legend, past and forecast frames, a clickable timeline, zoom, pan, pin readout and a hover crosshair. There is no sweep animation. ECCC GeoMet is the official radar; RainViewer is the fallback.
- **HOURLY**: the next 24 hours as a temperature curve and precipitation-chance bars, so you can see when rain or snow starts. The Dashboard also has a selectable hourly list.
- **WEEKLY**: 7-day high/low range bars with rain and snow chance and precipitation totals, plus 24-hour and 7-day accumulation totals.
- **OUTLOOK**: a wind compass dial with the past 6 hours of direction change, the hourly and weekly charts, yesterday comparison, sun and moon details.
- **SOURCES**: the station or grid point each value came from, source freshness, and the field-by-field cross-check difference with reasons.
- **Alerts**: official ECCC and NWS alerts in a banner that shows only when something is active. Severity has its own colour, and clicking an alert shows the full text.
- **Watch rules**: personal rules for frost, wind above a number, rain or snow starting, and temperature drop. A hit shows in the banner, appends a line to `notify.log`, and rings the terminal bell.
- **Saved places**: add, remove and switch places, detect the current place, and remember the last used place.
- **Units**: toggle metric or imperial for °C/°F, km/h/mph and mm/in.
- **Export**: save the current view as a text file or a self-contained HTML file to a folder you type, or copy it to the clipboard with OSC 52.
- **Offline cache**: weather, alerts, AQHI, radar index and history are cached on disk. When the network is down the app shows cached data with a `CACHED` marker and the last good time.
- **Bedside display**: `--serve` exposes the same data as a small HTTP server. The ESP32 board shows NOW, RADAR, HOURLY and WEEKLY tabs, with phone WiFi setup and a settings page.

## Quick start

### Release binary

```bash
cargo build --release
./target/release/weather-tui --version     # prints: weatherdeck 0.0.1
./target/release/weather-tui               # auto-detects the place on first run
```

### Cargo

```bash
cargo run --release                       # run the TUI
cargo run --release -- "Brandon"          # geocode, save and open a place
cargo run --release -- --print            # text report, no TUI
cargo run --release -- --locate           # detect the machine location again
cargo run --release -- --serve            # bedside display server on port 8765
cargo run --release -- --help
```

Other flags: `--port <PORT>` changes the `--serve` port, `--config <PATH>` uses another config file, and `--no-ai` forces the rule-based engine for one run. You need Rust and Cargo (edition 2021). Python 3 is needed for the PTY test, and PlatformIO is needed for the board firmware.

Run the tests:

```bash
cargo test
python3 tests/pty_mouse.py    # optional direct PTY run; WEATHER_TUI_BIN overrides the binary
```

`cargo test` runs 217 tests: 204 library tests, 1 mDNS test, 3 pipeline tests, 1 PTY mouse test and 8 bedside server tests. The PTY test boots the real binary in a pseudo-terminal and sends real mouse and key escape sequences.

Sample text output from `--print` (cut for space):

```text
Weather TUI — Winnipeg, Manitoba · units °C
Source: ECCC citypage (GeoMet) [OFFICIAL]
CURRENT
  ◐ -11°C  Partly cloudy
  Feels like -11°C · Humidity 75% · Wind NW 0 km/h · Pressure 1003 hPa
NEXT 12 HOURS
  15:00  ❄     -8°    -18°    30    NW 40 km/h  60 km/h  Slight snow
OUTLOOK
  Sunrise 08:25 · Sunset 16:31 · Day length 8h 06m · ● FULL MOON
  AQHI 1.8 (LOW — ideal air quality) · Winnipeg
```

## Controls

The terminal UI works with the mouse and the keyboard. The controls strip under the header shows `LOC`, `UNITS`, `MAP`, `LAYER`, `RANGE`, `SPEED`, `REFRESH` and `THEME`.

| Action | Mouse | Keyboard |
| --- | --- | --- |
| Switch tab | Left click a tab | `1`..`7`, `Tab` / `Shift-Tab` |
| Tabs | Dashboard, Radar, Briefing, Alerts, Help, Outlook, Sources | `1` `2` `3` `4` `5` `6` `7`, `?` for Help |
| Open a picker | Left click a control in the strip | `s` locations, `u` units, `m` map, `y` radar layer, `g` range, `f` speed, `i` refresh interval, `e` theme |
| Pick directly | Right click a control | Same keys open the picker, then `↑`/`↓` + `Enter` |
| Pick a dropdown row | Left click the row | `↑`/`↓`, `Home`/`End`, `Enter`; `Esc` closes |
| Refresh now | Right-click a panel and pick Refresh data | `r` |
| Saved locations | Left click `LOC`, or right-click a panel and pick Locations… | `s` location picker, `l` saved list (`Enter` use, `a` add, `x` remove), `n`/`p` next/previous |
| Detect location | Click "Detect location (auto)" in the LOC picker | `d` |
| Watch rules | Right-click a panel and pick My watch rules…, or click the banner; left click a rule row to toggle | `w` opens rules; `Space`/`Enter` toggle, `+`/`-` threshold, `a` add, `x` remove, `Esc` close |
| Export view | Right-click a panel and pick Export view…, then pick an entry | `x` opens export menu (text, HTML, copy) |
| Toggle theme | Left click `THEME` and pick | `t` |
| Select hour or day | Left click an hourly or daily row | Dashboard: `←`/`→` select hour, `↑`/`↓` scroll |
| Scroll panels | Mouse wheel over the panel | `↑`/`↓`, `PgUp`/`PgDn`; `k`/`j` work on some tabs |
| Expand an alert | Left click an alert row | `Enter` or `Space` on Alerts tab |
| Radar zoom | Mouse wheel over the scope | `+` / `-` |
| Radar pan | Drag on the scope | Arrows or `h` `j` `k` `l` |
| Radar pin | Left click a scope cell | Arrow keys pan; click pins the cell and shows coordinates |
| Radar timeline | Left click a timeline tick | `,` / `.` step frames, `Space` play/pause, `Home`/`End` oldest/newest |
| Radar recenter | Middle click the scope | `c` |
| Context menu | Right click any tab, panel, radar cell, alert row, location row or banner | Arrow keys + `Enter`; `Esc` closes |
| Close menu or picker | Left click outside | `Esc` |
| Quit | - | `q` or `Ctrl-C` |

## Bedside display board

The bedside display is a Freenove FNK0103B (also sold as FNK0114B) board: ESP32-WROOM-32E, 4 MB flash, no PSRAM, 2.8 inch ST7789 panel at 320x240 in landscape, XPT2046 resistive touch, and a CH340 USB serial chip. Firmware sources are in [`firmware/bedside/`](firmware/bedside/).

### Server: `--serve`

Run the server on a PC on the same local network as the board:

```bash
./target/release/weather-tui --serve
./target/release/weather-tui --serve --port 9000    # optional other port
```

The server listens on all interfaces, port 8765 by default. It uses plain HTTP with no TLS, so keep it on a trusted local network only. It uses the same forecast fetch, cache and radar source as the TUI.

| Endpoint | Returns |
| --- | --- |
| `GET /api/state` | JSON: location, units, server time/date, current conditions, hourly for the rest of today (up to 24 rows), 7-day forecast, source tag and a `stale` flag. About 2 to 4 KB. |
| `GET /api/radar` | JSON: image size, format, frame count, per-frame times, refresh interval, generation time and error if any. |
| `GET /api/radar/frame/<i>` | One pre-rendered 288x144 radar frame: header, RGB565 palette and 8-bit palette indices (41528 bytes). |

Check the server from the same PC:

```bash
curl http://localhost:8765/api/state
curl http://localhost:8765/api/radar
curl -s http://localhost:8765/api/radar/frame/0 | wc -c    # prints 41528 when a frame is ready
```

The server announces itself with mDNS as service `_weather-tui._tcp.local.`, instance `Weather TUI`, host `weather-tui.local.`, TXT `version=1` and the port. Radar frames are 288x144 pixels. The last 8 frames are kept in memory and refreshed every `radar_refresh_secs` (default 300 s). Each frame has a 56-byte header: magic `BRD1`, version 1, format 1 (8-bit palette index), width 288, height 144, frame index, frame count, frame Unix time, generated Unix time, palette count 17, and 17 RGB565 colours (34 bytes). Then comes the 288x144 row-major palette index data. Palette slots: 0 background, 1 water, 2 admin line / terrain relief, 3 coast, 4 border / road, 5 city dot, 6 location marker, 7-11 rain levels 1-5, 12-16 snow levels 1-5. Radar frames use the same embedded roads and relief as the TUI; relief reuses the dim admin slot and roads reuse the border slot, so the 17-colour palette and 41528-byte frame size are unchanged.

### Firmware build and flash

Install PlatformIO Core so `pio` is on your PATH, for example `pip install platformio`. Run these commands from the repository root:

```bash
pio run -d firmware/bedside
pio run -d firmware/bedside -t upload --upload-port /dev/ttyUSB0

# static test screen (rotation, scale and colour check)
pio run -d firmware/bedside -e test
pio run -d firmware/bedside -e test -t upload --upload-port /dev/ttyUSB0

# serial log
pio device monitor -b 115200
```

Use the serial port that exists on your machine if it is not `/dev/ttyUSB0`. The first build downloads the `TFT_eSPI` library.

### WiFi setup on the device

No WiFi name, password or server address is compiled into the firmware. They are stored in the board's NVS flash and set from a phone.

1. On first boot, or when the saved WiFi does not connect, the board starts an open setup access point named **Bedside-Setup**.
2. Join **Bedside-Setup** on your phone.
3. Open `http://192.168.4.1` in the phone browser.
4. Enter your WiFi name, WiFi password and screen brightness. That is all: the board finds the weather app on the same network by itself. A server address is only needed if discovery fails; it sits behind the collapsed "Advanced: set server address by hand" line.
5. Tap **Save**. The board saves the settings to NVS and reboots into the app.

Start `weather-tui --serve` before the board looks for it. The board tries, in order: saved address in NVS, mDNS browse for `_weather-tui._tcp`, then a /24 subnet scan on TCP 8765. The found address is saved and shown on the settings page. If nothing is found, the board shows **WAITING FOR SERVER** and retries every 30 s.

The board tabs are **NOW / RADAR / HOURLY / WEEKLY**, plus a **WIFI** screen. It fetches `/api/state` every 60 s, detects new frames from `/api/radar`, stores frames in LittleFS (up to 8), and loops them at 600 ms per frame. Open `http://<board-ip>/` from a phone or PC on the same network to change WiFi, brightness or the server address without reflashing. Touch calibration is under **CAL** on the WIFI screen. When the link drops, the last data stays on screen with a red **LINK LOST** marker.

## Case files

The printable case is in [`hardware/case/`](hardware/case/). It is a two-part 3D print for the Freenove 2.8 inch board in landscape. Assembled size is 91.4 x 55.4 x 15.9 mm.

| File | What it is |
| --- | --- |
| [`hardware/case/freenove_face.stl`](hardware/case/freenove_face.stl) | Face, bezel down on the print bed |
| [`hardware/case/freenove_back_cover.stl`](hardware/case/freenove_back_cover.stl) | Back cover, outer back down on the print bed |
| [`hardware/case/freenove_weather_case.3mf`](hardware/case/freenove_weather_case.3mf) | Both parts as two named objects, in millimetres |
| [`hardware/case/README.md`](hardware/case/README.md) | Print notes, hardware list and assembly steps |

Use the STL files one part per slicer job, or open both parts at once in the 3MF. Only the Face and Back Cover are in these files. There is no Freenove board model, STEP file, screws or reference body in the folder or in the 3MF. Print in PETG or PLA with a 0.4 mm nozzle, 0.2 mm layers, 3 walls and 20 % infill. You also need 4 x M3 x 12 mm button-head screws and 4 x M3 heat-set inserts. The case files are MIT licensed, like the code.

## Data sources, licences and limits

| Source | Used for | Licence and terms | Limits |
| --- | --- | --- | --- |
| ECCC citypage and GeoMet (`api.weather.gc.ca`) | Canadian current conditions, forecast, alerts, AQHI and radar | [ECCC Data Server End-use Licence](https://eccc-msc.github.io/open-data/licence/readme_en/) v2.1.1: free, commercial use allowed with attribution ("Data Source: Environment and Climate Change Canada"); alerts must not be altered in content or intent | Canada only. Citypage has no visibility, UV, yesterday daily data or daily rain/snow totals. AQHI only near reporting stations. No documented rate limit; use politely. |
| NWS (`api.weather.gov`) | US current conditions, forecast and alerts | US Government work, public domain. NWS asks for attribution and a descriptive User-Agent; the app sends one. | United States only. No API key. |
| Open-Meteo | Always-on cross-check, fallback, derived extras (visibility, UV, past hours, yesterday, daily totals), geocoding | Data under [CC BY 4.0](https://open-meteo.com/en/licence). Free API for non-commercial use with attribution. | Free tier: under 10,000 calls/day, 5,000/hour, 600/minute, 300,000/month. Commercial use needs a paid plan. No uptime guarantee. |
| RainViewer | Radar fallback and radar coverage cross-check | Free public API for personal and educational use only; attribution requested with a link to [rainviewer.com](https://www.rainviewer.com/api.html) | Free data is past radar only, about 2 hours at 10-minute steps, zoom up to 7, 100 requests/IP/minute. No SLA; data can be discontinued. Not for commercial or high-volume use. |
| Natural Earth (base) | Embedded map underlay: coastlines, lakes, country and state/province borders, cities | [Public domain](https://www.naturalearthdata.com/about/terms-of-use/) | 1:50m scale; no street-level detail. |
| Natural Earth 1:10m roads | Embedded radar underlay roads (major highways and secondary roads) | [Public domain](https://www.naturalearthdata.com/about/terms-of-use/); "Made with Natural Earth" is optional | 1:10m scale, simplified to about 1 km; main highways and major roads only, no local streets. Visibility opens one tier per zoom step, so roads are denser at closer zoom. |
| NOAA NCEI ETOPO 2022 | Embedded terrain hillshade under the radar echo (ETOPO 2022 15 arc-second global relief model, sampled to 0.5° global and 0.1° North America grids) | [CC0 1.0 Universal (public domain)](https://creativecommons.org/publicdomain/zero/1.0/). Attribution: NOAA National Centers for Environmental Information. 2022. *ETOPO 2022 15 Arc-Second Global Relief Model*. doi:[10.25921/fd45-gt74](https://doi.org/10.25921/fd45-gt74). Not for navigation. | Embedded and offline; heights quantized to 20 m; shaded relief appears on slopes over about 15 m/km, so flat prairie stays clear. |
| ipapi.co and ipinfo.io | First-run and `--locate` IP geolocation | Free key-less tiers; check each provider's terms | Needs network; falls back to timezone and city, then Winnipeg. |

The map underlay is fully embedded (`data/ne_map.bin`, `data/roads.bin`, `data/relief.bin`), so roads and terrain draw offline with no API key and need no network cache. The MIT licence covers the app code, documentation and case files; the embedded map data keeps its own open licences above (Natural Earth public domain, ETOPO 2022 CC0 1.0). Rebuild scripts: `scripts/gen_map.py`, `scripts/gen_roads.py` and `scripts/gen_relief.py`.

Cross-check details: Open-Meteo and RainViewer are always fetched as cross-check partners. The app compares fields such as current temperature, feels like, wind speed and direction, precipitation, next 12-hour rain/snow and radar coverage. It reports `AGREE` or `DISAGREE` with the difference and a confidence score with reasons. Official data stays primary by policy when it covers the place. The **SOURCES** tab and `--print` show every value with its origin.

## Configuration and cache

- Config: `~/.config/weather-tui/config.toml` (override with `--config <PATH>` or `WEATHER_TUI_CONFIG`).
- Cache: `~/.cache/weather-tui/` (override with `WEATHER_TUI_CACHE`).
- Watch log: `~/.cache/weather-tui/notify.log`.
- Example config: [`config.example.toml`](config.example.toml) with placeholder values.

Set up a config from the example:

```bash
mkdir -p ~/.config/weather-tui
cp config.example.toml ~/.config/weather-tui/config.toml
```

Edit the place, latitude, longitude and timezone placeholders before use. On first run the app auto-detects the place (IP lookup, then timezone fallback, then Winnipeg as the final fallback). Saved places, the last used place, the export folder and watch rules are stored in the config. The cache keeps weather, alerts, AQHI, radar index and refresh history, so the app keeps showing the last good data with a `CACHED` marker when the network is down.

The optional model backend uses an OpenAI-compatible HTTP endpoint, for example a local Ollama server. Set `model` and, if needed, the environment variable named by `api_key_env` (default `WEATHER_TUI_AI_KEY`). Keep keys in the environment, never in the config file or the repository. The model only writes narration; it never computes the cross-check. `--no-ai` forces the rule-based engine.

## Version and licence

- Version: `0.0.1`. Run `./target/release/weather-tui --version` to print `weatherdeck 0.0.1`. See [`CHANGELOG.md`](CHANGELOG.md).
- Licence: MIT, copyright (c) 2026 Josh Lynes. The same MIT Licence covers the Rust code, documentation and the case files in [`hardware/case/`](hardware/case/). See [`LICENSE`](LICENSE).
- Third-party names and services belong to their owners. No vendor files or stock firmware backups are included in this repository.

## Roadmap

- Publish the public `weatherdeck` repository, tag `0.0.1`, and attach prebuilt Linux release binaries.
- Add a CI workflow that builds and runs the tests on every push, then show its status badge.
- Cache radar frames on disk so a cold offline start can show radar too.
- Add more official source coverage where licence terms allow, and air quality data outside Canada.
- Expand the case options and display firmware polish.
