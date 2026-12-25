# WeatherDeck

WeatherDeck is a weather app that runs in two places:

- **In the terminal**: a full-screen, mouse-driven weather console with live
  radar, alerts, forecasts, source cross-checks and personal watch rules.
- **On a bedside display**: an ESP32 board with a 2.8 inch touch screen. It
  pulls weather and radar frames from WeatherDeck on your local network.

It uses free, key-less public weather sources. Official sources come first
(Environment Canada and the US National Weather Service), and a second source
is always fetched as a cross-check partner and fallback. There is no chat UI
and no paid service. The release name is WeatherDeck; the built binary is
named `weather-tui` (the original project name). The current version is
`0.0.1` and `weather-tui --version` prints `weatherdeck 0.0.1`.

## Screens

The terminal app has seven tabs. Switch with the mouse or the number keys.
The console uses a military field-console look with amber or green phosphor
colours.

| Tab | What it shows |
| --- | --- |
| **1 DASH** | Current conditions, alerts banner, current/hourly/daily panels. Current conditions include temperature, feels like, wind and gusts, humidity, dew point, pressure and trend, visibility, UV index, AQHI (Canada), sunrise and sunset, day length, moon phase, source chain, and the last good data time. |
| **2 RADAR** | Live radar scope with a map underlay, range rings, legend, zoom, pan, pin readout and a clickable timeline for past and forecast frames. No sweep animation. |
| **3 INTEL** | Briefing text from the built-in rules engine, or from an optional local model. It lists changes since the last refresh, history trends, ranked flags, source cross-check and radar nowcast confidence. |
| **4 ALERT** | Active official alerts with full text, severity colour, expiry and a plain-language meaning. Personal watch hits also appear here as `[WATCH]`. |
| **5 HELP** | Full field manual: mouse actions, keys, source policy, config paths and limits. |
| **6 OUTLK** | Wind compass dial with past 6 hour direction shift, 24 hour temperature curve and precipitation chance bars, 7 day high/low range bars, rain/snow totals for 24 hours and 7 days, sun and moon block, and yesterday comparison. |
| **7 SRC** | Station or grid point origin for each source, freshness, and the field-by-field cross-check difference with reasons. |

The alert banner shows only when an official alert or a watch rule is active.
Click it to open the alerts tab or the watch rules.

### Text captures

These are text captures from `--print`, cut for space. The TUI uses box
drawing, colours and mouse menus; it is not a bitmap screenshot.

```text
Weather TUI — Winnipeg, Manitoba · units °C
Source: ECCC citypage (GeoMet) [OFFICIAL]
CURRENT
  ◐ -11°C  Partly cloudy
  Feels like -11°C · Humidity 75% · Wind NW 0 km/h · Pressure 1003 hPa
NEXT 12 HOURS
  15:00  ❄     -8°    -18°    30    NW 40 km/h  60 km/h  Slight snow
  16:00  ❄     -9°    -19°    30    NW 40 km/h  60 km/h  Slight snow
  17:00  ◐     -9°    -20°     0    NW 40 km/h            Partly cloudy
```

```text
OUTLOOK
  Dew point -15°C · Visibility 18 km · UV 1.3 (LOW)
  Sunrise 08:25 · Sunset 16:31 · Day length 8h 06m · ● FULL MOON
  Next 24h: rain 0.0 mm · snow 0.0 cm | Next 7 days: rain 0.0 mm · snow 0.0 cm
  Yesterday: High -8° / low -13° · wind 20 km/h · rain 0.0 mm · snow 0.0 cm. Today's high is 2° colder.
  Wind past 6h: 09:00 NNW → 15:00 NW (-21° turn)
  AQHI 1.8 (LOW — ideal air quality) · Winnipeg · 2026-12-24T19:00:00Z
```

```text
RADAR [ECCC GeoMet radar composite [OFFICIAL]]
  6 frames over 60 min · latest frame Thu 13:54 local · view 240 km across (zoom 2, 2.50 km per cell)
  Echo covers 0.2% of view · peak moderate · at location none · nearest echo 40 km northwest
```

## Sources

No API keys are needed. Open-Meteo and RainViewer are always fetched as
cross-check partners; official data is kept as primary by policy when it
covers the place.

| Tier | Source | Used for |
| --- | --- | --- |
| Official | ECCC citypage (`api.weather.gc.ca`) | Current conditions and forecast for Canadian places |
| Official | NWS (`api.weather.gov`) | Current conditions and forecast for US places |
| Official | ECCC GeoMet alerts and NWS alerts | Weather alerts (Canada and US only) |
| Official | ECCC GeoMet AQHI observations | Air Quality Health Index for Canadian points (cached 30 min) |
| Official | ECCC GeoMet WMS radar (`RADAR_1KM_RRAI` + `RADAR_1KM_RSNO`) | Radar rain and snow composite for North America |
| Cross-check | Open-Meteo | Always fetched: field-by-field cross-check, fallback, and extra fields when the official payload lacks them |
| Cross-check | RainViewer | Radar fallback and radar coverage cross-check |

The cross-check compares fields such as current temperature, feels like, wind
speed and direction, precipitation, next 12 hour temperatures/rain/snow and
radar coverage. It produces a confidence score with reasons and flags
`AGREE` or `DISAGREE` with the difference. The **SRC** tab and `--print`
show every value with its origin.

## Keys and mouse

| Key | Action |
| --- | --- |
| `1`..`7` / `Tab` | Dashboard, Radar, Briefing, Alerts, Help, Outlook, Sources |
| `r` | Refresh weather, alerts, AQHI and radar now |
| `i` | Auto refresh interval picker |
| `u` | Units picker (metric/imperial, °C/°F, km/h/mph, mm/in) |
| `s` or `l` | Saved locations picker; `a` adds by name, `x` removes, `Enter` uses, `Esc` cancels |
| `d` | Detect location automatically |
| `n` / `p` | Next / previous saved location |
| `w` | My watch rules (frost, wind, rain/snow start, temperature drop) |
| `x` | Export the current view: text file, HTML file, or clipboard copy |
| `m` / `y` / `g` / `f` / `e` | Map underlay / radar layer / radar range / animation speed / theme pickers |
| `t` | Toggle amber / green theme |
| Dashboard | `↑`/`↓` scroll the hourly list, `←`/`→` select an hour |
| Radar | Arrows or `hjkl` pan, `+`/`-` zoom, `Space` play/pause, `,`/`.` step frames, `c` recenter, `Home`/`End` oldest/newest, click a timeline tick |
| Briefing / Alerts / Help / Outlook / Sources | `↑`/`↓`, `PgUp`/`PgDn` scroll; `Enter` expands an alert |
| Watch rules | `Space`/`Enter` toggle a rule, `+`/`-` change threshold, `a` add, `x` remove, `Esc` close |
| `q` / `Ctrl-C` | Quit |

The controls strip under the header shows `LOC`, `UNITS`, `MAP`, `LAYER`,
`RANGE`, `SPEED`, `REFRESH` and `THEME`. Left click a control to open it, or
right click it to open that picker directly. Right click any panel, radar
cell, alert row, location row or tab for its context menu. Left click hourly
or daily rows to select them, click the radar to pin a cell, hover for a
crosshair, use the wheel to zoom the radar, and drag to pan. Middle click the
radar recenters on the current place.

## Build and run

You need Rust and Cargo (edition 2021). Python 3 is needed only for the PTY
test. The firmware also needs PlatformIO (see below).

```bash
cargo build --release

./target/release/weather-tui --version     # prints: weatherdeck 0.0.1
./target/release/weather-tui               # auto-detects the place on first run
./target/release/weather-tui "Brandon"     # geocode, save and open a place
./target/release/weather-tui --locate      # detect the machine location again
./target/release/weather-tui --print       # text report, no TUI
./target/release/weather-tui --serve       # bedside display server, port 8765
./target/release/weather-tui --help
```

Useful options: `--config <PATH>` uses another config file, `--no-ai` forces
the rule-based engine for one run, `--port <PORT>` changes the `--serve`
port. You can also use `cargo run --release -- <args>`.

Run the tests on the current tree:

```bash
cargo test
python3 tests/pty_mouse.py    # optional direct PTY run; WEATHER_TUI_BIN overrides the binary
```

`cargo test` covers the library (199 tests), the mDNS test (1), the pipeline
tests (3), the PTY mouse test (1) and the bedside server tests (7): 211 tests
in total. The PTY test boots the real binary in a pseudo-terminal and injects
mouse and key escape sequences.

## Bedside display server (`--serve`)

`weather-tui --serve` starts a small HTTP server on all network interfaces,
port 8765 by default. It uses plain HTTP with no TLS, so keep it on a trusted
local network only. It uses the same forecast fetch, disk cache and radar
source as the TUI.

| Endpoint | Returns |
| --- | --- |
| `GET /api/state` | JSON: location, units, server time/date, current conditions, hourly for the rest of today (up to 24 rows), 7-day forecast, source tag and a `stale` flag. About 2 to 4 KB. |
| `GET /api/radar` | JSON: image size, format, frame count, per-frame times, refresh interval, generation time and error if any. |
| `GET /api/radar/frame/<i>` | One pre-rendered 288x144 radar frame: header, RGB565 palette and 8-bit palette indices. |

Shortened `/api/state` example:

```json
{
  "version": 1,
  "location": "Winnipeg, Manitoba",
  "units": {"system":"metric","temp":"°C","wind":"km/h","precip":"mm","snow":"cm","distance":"km"},
  "time": {"unix":1798109733,"iso":"2026-12-24T08:15:33-06:00","date":"2026-12-24","time":"08:15","weekday":"Thu","tz":"America/Winnipeg","utc_offset_seconds":-21600},
  "current": {"temp":-12.0,"feels":-18.0,"condition":"Slight snow","code":71,"is_day":false,"humidity":82.0,"wind":14.0,"wind_dir":"NW"},
  "hourly": [{"time":"09:00","temp":-12.0,"feels":-18.0,"code":71,"condition":"Slight snow","pop":40.0}],
  "daily": [{"date":"2026-12-24","weekday":"Thu","hi":-8.0,"lo":-19.0,"code":71,"condition":"Slight snow"}],
  "source": "ECCC·OFF",
  "stale": false
}
```

Radar frames are 288x144 pixels. The last 8 frames are kept in memory and
refreshed every `radar_refresh_secs` (default 300 s). Each frame is 41528
bytes, little endian: magic `BRD1` (4), version 1 (1), format 1 for 8-bit
palette index (1), width 288 (2), height 144 (2), frame index (1), frame
count (1), frame Unix time (4), generated Unix time (4), palette count 17
(2), 17 RGB565 colours (34), then 288x144 palette indices row-major (41472).
Palette slots are: 0 background, 1 water, 2 admin line, 3 coast, 4 border,
5 city dot, 6 location marker, 7-11 rain levels 1-5, 12-16 snow levels 1-5.
Echo sits over the map; the location marker sits on top.

The server announces itself with mDNS as service `_weather-tui._tcp.local.`,
instance `Weather TUI`, host `weather-tui.local.`, TXT `version=1` and the
port. When the network is down, the server keeps serving cached state and
sets `stale` in `/api/state`.

## Bedside display firmware

The firmware lives in `firmware/bedside/`. It targets the Freenove FNK0103B
(and FNK0114B) board: ESP32-WROOM-32E, 4 MB flash, no PSRAM, 2.8 inch ST7789
panel used in landscape at 320x240, XPT2046 resistive touch, and a CH340 USB
serial chip for power and flashing.

Install PlatformIO Core so that `pio` is on your PATH (for example
`pip install platformio`). Build and flash from the repository root:

```bash
# real app (default environment)
pio run -d firmware/bedside
pio run -d firmware/bedside -t upload --upload-port /dev/ttyUSB0

# static test screen (rotation, scale and colour check)
pio run -d firmware/bedside -e test
pio run -d firmware/bedside -e test -t upload --upload-port /dev/ttyUSB0

# serial log
pio device monitor -b 115200
```

Use the serial port that exists on your machine if it is not `/dev/ttyUSB0`.
The first build downloads the `TFT_eSPI` library.

### First-time WiFi and server setup

No WiFi name, password or server address is compiled into the firmware.
They are stored in the board's NVS flash and set from a phone.

1. On first boot, or when the saved WiFi does not connect, the board starts
   an open setup access point named **Bedside-Setup**.
2. Join **Bedside-Setup** on your phone.
3. Open `http://192.168.4.1` in the phone browser.
4. Enter your WiFi name, WiFi password and screen brightness. That is all:
   the board finds the weather app on the same network by itself. A server
   address is only needed if discovery fails; it sits behind the collapsed
   "Advanced: set server address by hand" line.
5. Tap **Save**. The board saves the settings and reboots into the app.

Start `weather-tui --serve` on a PC on the same local network first. The
board finds it in this order: saved address in NVS, mDNS browse for
`_weather-tui._tcp`, then a /24 subnet scan on TCP 8765. The found address is
saved and shown on the settings page. If nothing is found, the board shows
WAITING FOR SERVER and retries every 30 s.

### Screen, settings and offline behaviour

The board has tabs **NOW / RADAR / HOURLY / WEEKLY** and a **WIFI** settings
screen. It fetches `/api/state` every 60 s, detects new radar frames from
`/api/radar`, stores frames in LittleFS (up to 8) and loops them at 600 ms
per frame. Open `http://<board-ip>/` from a phone or PC on the same network
to change WiFi, brightness, or the server address without reflashing. Touch
calibration is under **CAL** on the WIFI screen. When the link drops, the
last data stays on screen with a red **LINK LOST** marker; with no data yet
it shows **WAITING FOR SERVER**.

The firmware README has pin settings, touch calibration notes and memory
details. Vendor files and the stock flash backup are not in this repository;
keep them on your own PC if you want a backup.

## Case files (`hardware/case/`)

The case is a two-part 3D print for the Freenove 2.8 inch board in landscape.
Assembled size is 91.4 x 55.4 x 15.9 mm.

| File | What it is |
| --- | --- |
| `freenove_face.stl` | Face, bezel down on the print bed |
| `freenove_back_cover.stl` | Back cover, outer back down on the print bed |
| `freenove_weather_case.3mf` | Both parts as two named objects, in millimetres |
| `README.md` | Print notes, hardware list and assembly steps |

Use the STL files one part per slicer job, or the 3MF to open both parts at
once. Only the Face and Back Cover are in these files: no Freenove board
model, STEP file, screws or reference bodies are included. Print in PETG or
PLA with a 0.4 mm nozzle, 0.2 mm layers, 3 walls and 20 % infill. You also
need 4 x M3 x 12 mm button-head screws and 4 x M3 heat-set inserts. See
[`hardware/case/README.md`](hardware/case/README.md) for the full settings
and assembly order.

## Configuration and cache

- Config: `~/.config/weather-tui/config.toml`. Override with `--config <PATH>`
  or `WEATHER_TUI_CONFIG`.
- Cache: `~/.cache/weather-tui/`. Override with `WEATHER_TUI_CACHE`.
- Watch log: `~/.cache/weather-tui/notify.log`.
- Example config: [`config.example.toml`](config.example.toml) with placeholder
  values. Copy it and edit the place, units, refresh time, watch rules and
  optional model settings.

On first run the app auto-detects the place (IP lookup, then timezone
fallback, then Winnipeg as the final fallback). Saved locations, the last
used place, the export folder and watch rules are stored in the config.
The cache keeps weather, alerts, AQHI, radar index and refresh history, so the
app keeps showing the last good data with a `CACHED` marker when the network
is down.

The optional model backend uses an OpenAI-compatible HTTP endpoint (for
example a local Ollama server). Set `model` and, if needed, the environment
variable named by `api_key_env` (default `WEATHER_TUI_AI_KEY`). Keep keys in
the environment, never in the config file or the repository. The model only
writes narration; it never computes the cross-check. `--no-ai` forces the
rule-based engine.

## Limits

- AQHI comes from ECCC and covers Canadian points only. Elsewhere the field
  shows `n/a`.
- Alerts cover Canada (ECCC) and the United States (NWS) only.
- ECCC citypage has no visibility, UV, yesterday daily data or daily rain/snow
  totals. For those derived extras the app falls back to the Open-Meteo
  cross-check payload. Primary current values stay official, and the Sources
  tab names each origin.
- Open-Meteo sunrise/sunset can differ from ECCC by an hour; official sun
  times win when present.
- Radar frames are kept in memory on the server, not fully disk-cached. On a
  cold offline start the forecast and alerts come from cache, but radar waits
  for the network. RainViewer snow/rain detection is a colour heuristic, and
  radar intensity classes are approximate.
- The map underlay uses Natural Earth 1:50m data. It shows coastlines,
  borders, lakes and major cities, not street-level detail.
- Saved watch hits are local only: banner, `notify.log` and terminal bell. No
  phone push. A rule re-arms after its condition clears and is checked on
  refresh.
- Location detection needs network for the IP lookup; without it the timezone
  and city fallback still works, with Winnipeg as the final fallback.
- Clipboard copy uses OSC 52, which depends on terminal support. Export writes
  text or HTML to a folder that must be writable.
- IP geolocation and geocoding use Open-Meteo and ipapi/ipinfo free services;
  check their terms for heavy use. RainViewer's free public API is for
  personal use; check its terms before commercial or heavy use.
- The rooted `case/` working folder, PlatformIO build output, local configs,
  caches, backups and vendor files are not part of the repository.

## Licence

MIT Licence, copyright (c) 2026 Josh Lynes. The same MIT Licence applies to
the Rust code, documentation and the case files in `hardware/case/`. See
[`LICENSE`](LICENSE).

Third-party names and services (Environment Canada, NWS, Open-Meteo,
RainViewer, Freenove) belong to their owners. No vendor files are included.
