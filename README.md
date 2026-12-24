# weather-tui

A mouse-driven, tactical weather console for the terminal, written in Rust
with [ratatui](https://ratatui.rs). It looks like a field command console
(NORAD-style amber or green phosphor, boxed frames, station ID, grid
reference, UTC + local clocks, flashing alert banner, radar scope with a map
underlay, range rings, bearing ticks, sweep and pins), and it drives
completely with the mouse as well as the keyboard.

Weather comes from **official sources first** (ECCC, NWS, ECCC GeoMet radar),
with third-party sources (Open-Meteo, RainViewer) as cross-check partner and
fallback. A rule-based intelligence layer compares the sources field by field,
tracks what changed since the last refresh and over saved history, and shows a
confidence score with reasons. No chat, no API keys, no paid services. Runs
offline-safe: the last good data is cached on disk and shown with a
`CACHED (offline)` marker when the network is down.

```bash
cargo build --release
./target/release/weather-tui              # auto-detects the location on first run
./target/release/weather-tui --locate     # re-detect the machine location now
./target/release/weather-tui "Brandon"    # geocode, save and open a place
./target/release/weather-tui --print      # text report, no TUI (pipe-friendly)
./target/release/weather-tui --help
```

## Location detection

On first run with no saved location, and whenever `--locate` is passed or
**Detect location (auto)** is picked in the LOC dropdown, the app finds where
the machine is:

1. `ipapi.co` (key-less IP geolocation, 2.5 s timeout);
2. `ipinfo.io` (key-less fallback, 2.5 s timeout);
3. system timezone → nearest main city from the built-in city table;
4. Winnipeg, with a clear note that detection failed.

The status line shows what was detected and which source supplied it. A
detected station is saved to the config as the home station (`home = true`,
shown as `★` in the location picker) and becomes the active station. Manual
add, rename, switch and remove all still work, and old saved stations are
kept.

## Controls

### Mouse

Mouse capture uses crossterm with SGR mode (`?1006` plus button/motion
tracking). Capture is turned off and the terminal is restored on quit, on
`q`/`Ctrl-C`, on panic (custom panic hook) and on `SIGTERM`/`SIGHUP`/`SIGINT`.
Copy actions use OSC 52, so they need a terminal that accepts clipboard
escapes.

| Action | What it does |
| --- | --- |
| Left click tab | Switch section (DASH / RADAR / INTEL / ALERT / HELP) |
| Left click a control in the controls strip | Open its dropdown (`LOC`, `UNITS`, `MAP`, `LAYER`, `RANGE`, `SPEED`, `THEME`) |
| Right click a control | Open that field's picker directly |
| Left click a dropdown row | Pick that entry |
| Click outside / `Esc` | Close the dropdown |
| Left click hourly row | Select that hour (title shows `SEL hh:00`, status line shows the summary) |
| Left click daily row | Select that day (status line shows the day line) |
| Left click alert row | Expand / collapse the alert (rank, time and meaning are shown) |
| Left click location row (picker) | Switch to that saved location |
| Left click radar cell | Pin the cell and show the nearest cell readout in RADAR INFO |
| Left click banner | Open the Alerts tab |
| Right click anywhere | Context menu for the tab, panel, radar cell, alert row or location row under the cursor; the same menu works with arrows + Enter or Esc |
| Mouse wheel | Scroll the hourly list, briefing, alerts list or help; over the radar scope it zooms in / out |
| Drag on the radar scope | Pan the radar view (a click without movement pins instead) |
| Middle click on the radar | Recenter on the current location |
| Hover | Highlights clickable rows, tabs, controls and menu items; shows a crosshair `┼` on the radar cell under the cursor |

Context menus exist for every panel: radar cell (set as radar origin,
forecast at this point, copy raw cell value, copy coordinates, recenter, zoom
in/out), tabs, CURRENT, HOURLY, DAILY, alerts banner/list/detail, INTEL,
SOURCES, RADAR INFO, help, status bar, console header/footer, location rows
(switch, rename, remove, add) and the point forecast popup.

### Keys

All pass-1 and pass-2 keys still work.

| Key | What it does |
| --- | --- |
| `1` `2` `3` `4` `5` / `Tab` | Dashboard · Radar · Briefing · Alerts · Help |
| `r` | Refresh weather, alerts and radar now |
| `s` | Saved-location dropdown (switch, add, detect) |
| `u` | Units dropdown |
| `m` | Map underlay dropdown |
| `y` | Radar layer dropdown (composite / rain / snow) |
| `g` | Radar range dropdown |
| `f` | Animation speed dropdown |
| `e` | Theme dropdown |
| `l` | Saved locations list: `Enter` use, `a` add by name, `x` remove, `Esc` cancel; right-click a row to switch/rename/remove/add |
| `d` | Detect location (auto) |
| `t` | Toggle theme (amber / green phosphor) |
| `n` / `p` | Next / previous saved location |
| Dropdown open | `↑`/`↓` or `Home`/`End` move, `Enter` picks, `Esc` closes, another control key opens that picker |
| Dashboard | `↑`/`↓` scroll the hourly list, `←`/`→` select the hour |
| Radar | arrows or `hjkl` pan, `+`/`-` zoom, `space` play/pause loop, `,`/`.` step frames, `c` recenter, `Home`/`End` oldest/newest |
| Briefing / Alerts / Help | `↑`/`↓`, `PgUp`/`PgDn` scroll; `Enter` expands an alert |
| `q` / `Ctrl-C` | Quit |

The controls strip sits under the header and shows every picker's current
value. It is hidden on very short terminals; the keys and context menus still
work there.

## Radar and map underlay

The scope draws a real map under the precipitation echo, in dim colours, so
the echo still pops:

* **Data**: Natural Earth 1:50m coastlines, lakes, country borders, state and
  province borders, plus major city points and labels, embedded in the binary
  (`data/ne_map.bin`, generated by `scripts/gen_map.py`). No key, no network,
  no tile server.
* **Styles**: `OFF` (echo only), `COAST` (coast + lakes), `BORDERS` (+ country
  and state/province lines), `FULL` (+ major cities and labels). Pick with
  `MAP` or `m`.
* **Order**: map first, echo on top, then range rings, markers, city labels,
  the `◉` location marker, the `◆` pin and the `┼` hover marker.
* **Echo palette**: dBZ-like classes (weak / light / moderate / heavy / very
  heavy) with separate rain and snow colours, keyed to the same classes as
  the on-screen legend. Weak echo stays visible, strong echo is bright.
* **Legend and scale**: intensity legend with classes and colours, a range
  scale in km, the current range width, and the frame time. The `LAYER` picker
  filters composite, rain only or snow only.
* **Range**: 960 / 480 / 240 / 120 / 60 / 30 km wide (`RANGE` or `g`), or zoom
  with the wheel and `+`/`-`.

## Source policy as built

| Tier | Source | Used for |
| --- | --- | --- |
| Official | ECCC citypage (`api.weather.gc.ca/collections/citypageweather-realtime`) | Current conditions + forecast for Canadian locations |
| Official | NWS (`api.weather.gov` points → hourly / gridpoint / nearest station observation) | Current conditions + forecast for US locations |
| Official | ECCC GeoMet alerts + NWS alerts | Alerts (point-in-polygon filtered for ECCC) |
| Official | ECCC GeoMet WMS radar (`RADAR_1KM_RRAI` + `RADAR_1KM_RSNO`, EPSG:4326, 6-min product grid) | Radar for views whose center is in 15..85N, 170W..40W (rain + snow composited) |
| Third-party | Open-Meteo | Always fetched: cross-check partner, and fallback when official fails or does not cover the country |
| Third-party | RainViewer | Radar fallback when GeoMet fails or the view is outside its coverage; also the radar coverage cross-check when GeoMet is used |

How the chain behaves:

* **Forecast/conditions**: official source is tried first for CA/US. Open-Meteo
  is always fetched too (it is the comparison partner). If the official
  source fails or returns no data, Open-Meteo becomes the primary. If both
  answer, the cross-check decides: official wins unless it is cached/stale
  while the third-party source is fresh. Other countries use Open-Meteo only
  and say so in the SOURCES panel.
* **Alerts**: official only (ECCC GeoMet for Canada, NWS for the US). Other
  countries show an explicit "no alert feed" note instead of pretending there
  are no alerts.
* **Radar**: GeoMet official first when the view is in coverage. If GeoMet
  errors or returns no frames, RainViewer is used instead. When GeoMet is
  used, RainViewer's latest coverage is fetched for the radar coverage
  cross-check (a failure just means no radar check).
* **Visible provenance**: every panel title carries a source badge such as
  `[ECCC·OFF]`, `[OPENMETEO·3P]`, `[GEOMET·OFF]`. The SOURCES // CROSS-CHECK
  panel lists each source tried, its tier, freshness, errors, the preferred
  source, the confidence and the reasons. Panel bodies and the radar info
  panel repeat the full source name and tier.
* **Cache per source**: disk cache keys are per source and location
  (`eccc_citypage_<loc>`, `nws_<loc>`, `forecast_<loc>`, `alerts_<loc>`,
  RainViewer index). TTL: forecast 10 min, alerts 5 min, radar index 5 min.
  Stale entries are used only when the live fetch fails and are marked
  `CACHED`. RainViewer tiles are cached in memory per session. GeoMet radar
  frames are fetched fresh on each radar rebuild (the product updates every
  6 min).
* **Politeness**: one shared reqwest client with a descriptive User-Agent
  (`weather-tui/<version> ...`), 8 s connect timeout, 20 s request timeout,
  per-source caching, concurrent-but-bounded tile fetches, and GeoTIFF/WMS
  requests sized to the visible view.

Map data: [Natural Earth](https://www.naturalearthdata.com/), 1:50m
Cultural and Physical vectors, public domain.

## AI cross-check between sources

The rule and tool layer does real computation; the optional model only
narrates the result. No chat interface.

* **Fields compared** (official vs third-party): current temp (±2 °C), feels
  like (±3 °C), wind speed (±10 km/h), wind direction (±45°), current precip
  (±1 mm), next-12h mean temp (±2.5 °C), next-12h rain (±2 mm), next-12h snow
  (±2 cm), next-12h precip chance (±30 %), next-12h max gust (±15 km/h), and
  radar coverage (≥ 8 percentage points AND > 50 % relative difference).
* **Status per field**: AGREE, DISAGREE or N/A (missing on one side), with a
  one-line explanation of why the field landed there. Delta is always
  third-party minus official.
* **Confidence**: score starts at 100, −25 per disagreement, −5 per missing
  field, −10 per stale source, −10 per observation more than 2 h older than
  the freshest source, −5 per fetch older than 1 h, −5 for a > 90 min gap
  between the two observation times, clamped 15..100. HIGH = 0
  disagreements, ≤ 1 missing and ≤ 5 points of penalties; MEDIUM = ≤ 1
  disagreement and ≤ 20 points; otherwise LOW. The reasons are listed in the
  panel, the briefing and `--print`.
* **Trust decision**: official tier stays primary by policy, unless it is
  stale while the third-party source is fresh, in which case third-party
  becomes primary. The reason is stored and shown.
* **Consumers**: the SOURCES // CROSS-CHECK panel and radar CROSS-CHECK panel,
  the briefing (INTEL tab: `XCHK <level> <score>` line, `REASONS:` line and
  the `crosscheck` list in `Briefing`), the rules text, the `--print` report,
  and the tool registry (`cross_check_sources`) so the model digest carries
  the verdict as context. The model never computes the comparison itself.

## Built-in intelligence

All of this runs with rules only; the model backend is optional narration.

* **What changed since last refresh**: temperature, wind, pressure and
  condition deltas against the previous refresh of the same station (or the
  last cached sample after a restart), with the age of the old snapshot.
* **History trends**: a small per-location history (up to 48 samples, saved
  to the cache as `history`) gives temperature, pressure and wind trends over
  the saved window, plus min/max.
* **Radar nowcast**: motion track, distance, ETA to the saved location, and a
  nowcast confidence score with reasons (frame count, span, motion
  steadiness, track alignment, ETA near-term).
* **Alerts**: ranked by severity and ending time, with rank number, time
  phrase ("ends in 2 h 10 min"), and a plain-language "what it means for
  you" line in the list, detail view and briefing.
* **Cross-check**: out-of-date detection, per-field explanation, confidence
  with reasons (above).
* **Model (optional)**: an OpenAI-compatible endpoint receives the tool
  digest and the rule draft, and may rewrite the headline, next 12 h, commute,
  flags, radar hint, changes and history. Missing or invalid model keys fall
  back to the rule text. `--no-ai` forces rules for one run.

Tool registry (9 tools): `get_current`, `get_forecast`, `get_alerts`,
`get_radar_summary`, `get_history`, `compute_trends`,
`get_refresh_changes`, `get_history_trends`, `cross_check_sources`.

## Units and configuration

`units = "auto"` (default) picks imperial for US locations and metric
everywhere else. Force it with `units = "metric"` or `units = "imperial"`, or
use the `UNITS` dropdown.

`~/.config/weather-tui/config.toml` (override with `--config` or
`WEATHER_TUI_CONFIG`). A missing file means defaults, auto-detection and
Winnipeg as the fallback station.

```toml
units = "auto"            # auto | metric | imperial
refresh_secs = 600        # weather refresh (30..86400)
radar_refresh_secs = 300  # radar index + frame refresh
radar_zoom = 2            # 0 = 960 km wide, each step halves the ground distance per cell (max 5)
radar_loop = true
map = "full"              # off | coast | borders | full (map underlay style)
radar_product = "composite" # composite | rain | snow
anim_speed = "normal"     # slow | normal | fast
theme = "amber"           # amber | green phosphor
official_first = true     # official sources first; third-party is cross-check and fallback
sweep = true              # radar scope sweep animation
mouse = true              # capture mouse events (SGR mode); keyboard always works

[[locations]]
name = "Winnipeg"
region = "Manitoba"
country = "Canada"
country_code = "CA"
latitude = 49.8951
longitude = -97.1384
timezone = "America/Winnipeg"
home = true

[ai]
backend = "auto"                    # auto | rules | model
base_url = "http://127.0.0.1:11434/v1"
model = ""                          # e.g. "llama3.2"; empty = rule-based only
api_key_env = "WEATHER_TUI_AI_KEY"  # optional, for hosted OpenAI-compatible endpoints
timeout_secs = 25
```

Cache: `~/.cache/weather-tui/` (override with `WEATHER_TUI_CACHE`). `--no-ai`
disables the model for one run without touching the config file.

## Architecture

```
src/
  main.rs          entry point: CLI, first-run/--locate detection, TUI event loop
                   with mouse capture + signals, async workers, radar worker
                   (GeoMet first, RainViewer fallback), --print
  app.rs           state machine: tabs, keys, mouse handling, dropdowns, hit targets,
                   context menus, rename/add input, point forecast popup, drag/pin,
                   history and previous-sample tracking
  locate.rs        IP geolocation (ipapi.co, ipinfo.io), timezone -> nearest city,
                   Winnipeg fallback, apply to config
  dropdown.rs      dropdown kinds, entries, current values, key map
  mapdata.rs       embedded Natural Earth vectors -> dim character underlay
  theme.rs         amber and green phosphor palettes + reusable styles
  tactical.rs      station ID, Maidenhead grid ref, coordinate/clock formatting
  hits.rs          HitMap: every clickable rect with its HitTarget, z-ordered
  clipboard.rs     OSC 52 clipboard escape (no external crate)
  ui/mod.rs        all ratatui drawing (tactical console), wide/narrow/tiny layouts,
                   controls strip, dropdowns, map underlay, legend
  config.rs        config.toml load/save, saved locations, theme/map/product/speed
  units.rs         unit system choice + formatting, compass words
  wmo.rs           WMO weather code -> text and single-width glyph
  cache.rs         JSON disk cache with TTL and stale fallback
  sources/
    mod.rs         tier/source metadata, official-first chain, per-source cache
    eccc.rs        ECCC citypage client + parser
    nws.rs         NWS points/hourly/gridpoint/observation client + parser
    radar_eccc.rs  GeoMet WMS radar client, rain+snow composite, sampling
  crosscheck.rs    field-by-field comparison, thresholds, confidence + reasons,
                   freshness penalties, trust policy
  api/
    open_meteo.rs  forecast + geocoding client and parser
    alerts.rs      NWS and ECCC clients, parsers, point-in-polygon filter,
                   ranking, ending-time phrases, plain-language meaning
    rainviewer.rs  radar index, PNG tile decode -> RGBA
  radar.rs         Web Mercator sampling onto a 96x26 grid, level classification,
                   coverage %, cell<->lat/lon, motion estimate, track/ETA math,
                   nowcast confidence, GeoMet RGB classification
  ai/
    tools.rs       tool registry: 9 tools incl. changes, trends and cross-check
    rules.rs       deterministic engine: headline, changes, history, next 12h,
                   commute, flags, radar hint, cross-check lines
    history.rs     per-location refresh history and trend detection
    backend.rs     ModelBackend trait + OpenAI-compatible HTTP backend
    mod.rs         Intelligence: rules first, optional model narration, validation
```

### Concurrency model

One tokio runtime, one UI loop. Blocking terminal input runs on its own OS
thread and forwards key, mouse and resize events into an unbounded channel.
Network work is split into independent tasks reporting through the same
channel:

* **Weather refresh task** - one per refresh/location change; result carries
  `(loc_key, seq)` and is dropped if the user already moved on. It fetches the
  whole source chain (official + Open-Meteo) and alerts.
* **Radar worker** - owns the tile cache and radar index, receives the latest
  view over a `watch` channel, tries GeoMet official frames first, then
  RainViewer, computes the radar coverage cross-check, samples frames and
  sends them back. Animation is an index tick in the UI loop.
* **Point forecast task** - right-click "Forecast at this point" fetches the
  source chain for the clicked coordinates and fills the popup.
* **Model task** - runs only when a model is configured. Rule briefing shows
  immediately; the model rewrite replaces it when it arrives. Stale results
  for an old location/sequence are ignored.

### Drawing, hit map and mouse

`ui::draw(f, &mut App)` is split: the draw builds a local `HitMap` of every
clickable rect (tabs, rows, panels, controls, dropdown rows, radar cells, menu
items, popups) with the topmost target winning, then stores it on `app.hits`
together with the current `RadarGeom` (grid origin, visible cols/rows,
offsets). `App::handle_mouse` turns a crossterm `MouseEvent` into hover, click,
context menu, drag or scroll actions using that map, so a click always matches
exactly what was last drawn. Dropdowns and context menus are drawn last and
register their items last, so their clicks win over whatever is underneath.
The same `open_menu` / `run_menu_action` path is used by right-click and by
the keyboard menu (`↑`/`↓`/`Enter`/`Esc`).

Terminal restoration: `ratatui::init()` + `EnableMouseCapture` on entry,
`DisableMouseCapture` + `ratatui::restore()` on all exits, a panic hook that
disables mouse capture, shows the cursor and leaves the alternate screen, and
tokio signal handlers for SIGTERM/SIGHUP/SIGINT that set quit and break the
loop through the normal restore path.

### Radar rendering

* View = center lat/lon + zoom. One terminal cell = `10 / 2^zoom` km on the
  ground, drawn as two half-block pixels (`▀`) with true-colour foreground and
  background.
* Map underlay comes from the embedded Natural Earth data, projected to the
  same grid and drawn in dim colours before the echo. City labels and markers
  draw after the echo so they stay visible.
* GeoMet frames are sampled from WMS GetMap responses for the visible bounding
  box (single LAYER per request, rain and snow composited); frame times sit on
  the 6-minute product grid and animation steps every 12 minutes so every
  frame time stays valid. RainViewer frames sample tiles the same way as pass 1.
* Scope chrome: boxed frame with title, bearing ticks on the top border, N/E/S/W
  on the border edges, range rings, centre cross, blinking sweep wedge
  (`app.sweep_deg` advances on the UI tick), location marker `◉`, pin marker
  `◆`, hover marker `┼` (markers override echo cells so they remain visible).
  The legend shows intensity classes and colours, the range scale in km and the
  frame time.
* **Motion**: intensity grid binned to 24x12 and matched against the previous
  frame over ±4 bins; centroid + velocity gives direction, speed, track class
  (`likely`, `possible`, `unlikely`), ETA and a nowcast confidence score with
  reasons.
* **Levels** (light..very heavy) are approximate (GeoMet RGB classes or
  RainViewer alpha bands + warm-colour boost). Use the picture for truth; the
  text summary is a guide.

## Tests

```bash
cargo test                     # 174 lib + 3 pipeline + 1 PTY test = 178
python3 tests/pty_mouse.py     # run the PTY scenario directly (needs python3)
```

Coverage includes:

* parsing of captured API fixtures (Open-Meteo forecast + geocoding, NWS
  alerts and forecast/observations, ECCC alerts, ECCC Winnipeg citypage),
  point-in-polygon filtering, GeoMet WMS URL/time-grid/sampling/RGB classes,
  PNG tile decoding, RainViewer index parsing, cache TTL/stale fallback, WMO
  codes, unit formatting, source metadata/tier labels;
* location detection: source order and labels, timezone fallback, Winnipeg
  fallback note, apply-to-config keeps saved stations and marks the home
  station (`--locate` also checked by hand against the live service);
* source comparison: agreeing sources -> HIGH 100, one or two disagreements ->
  MEDIUM, many -> LOW, stale official loses to fresh third-party, missing
  fields are not disagreements, radar coverage comparison, real ECCC vs
  Open-Meteo disagreement fixture, mixed-tier selection, freshness penalties
  and reasons;
* AI: history record/trend, change notes, alert ranking and ending-time
  phrases, alert meaning, nowcast confidence, tool registry consistency and
  outputs, rule briefing sections, model reply parsing, model
  failure/invalid-JSON fallback, model changes/history fallback;
* hit map z-order, rect lookup and radar geometry round trip; station ID,
  Maidenhead locator, UTC/local clocks with half-hour offsets; amber/green
  palettes; OSC 52 base64 wrapping;
* UI with ratatui `TestBackend` built from synthetic chain + radar data:
  wide/medium/narrow/tiny layouts at five terminal sizes for every tab,
  loading/error states, tab clicks, hourly/daily/alert-row clicks, location
  picker mouse add/switch/rename/remove, hover highlight, radar cell click +
  pin readout, right-click context menus on every panel with action execution,
  menu clamped on screen and hover-select, wheel zoom, drag pan, theme toggle,
  point forecast popup, help manual, controls strip, dropdown keyboard/mouse/
  right-click interaction, map underlay rendering, alert meaning and refresh
  change/history sections;
* **PTY test** (`tests/pty_mouse.rs` + `tests/pty_mouse.py`): runs the real
  binary in a 124x38 pseudo-terminal and injects real SGR mouse escape
  sequences (`\x1b[<0;x;yM` left, `\x1b[<2;x;yM` right, `\x1b[<32;x;yM` drag,
  `\x1b[<64/65;x;yM` wheel, `\x1b[<35;x;yM` hover) plus `q` and SIGTERM. A
  small ANSI screen model locates labels on the rendered grid; the test checks
  mouse capture enabled (`?1006h`/`?1000h`/`?1003h`), tab switching, hover
  crosshair, radar context menu action, pin readout, wheel zoom, drag pan,
  context menus on dashboard/help panels, dropdowns opened by left click,
  right click and keyboard with a real pick, outside-click closing, clean exit
  codes and terminal restore (`?1006l`/`?1000l`/`?1049l`/`?25h`).

## Open items

* NWS radar is not used: the `api.weather.gov` radar stations return a
  greyscale basemap + separate layer products that did not fit the character
  scope cleanly, so ECCC GeoMet is the official radar and RainViewer is the
  fallback.
* GeoMet radar frames are not disk-cached (fetched fresh per rebuild); the
  RainViewer index is disk-cached and tiles are memory-cached.
* ECCC citypage hourly data has no precipitation amounts (shows `-`), so the
  current-precip and 12h rain/snow cross-check fields are N/A for CA when ECCC
  is primary; the app flags them as N/A rather than as disagreements.
* Radar intensity classes are heuristic (GeoMet RGB classes or RainViewer
  alpha bands + warm-colour boost); snow vs rain from RainViewer is a colour
  heuristic.
* The map underlay is Natural Earth 1:50m: good for coastlines, borders and
  lakes, but no street-level detail. City labels are the built-in major-city
  list, not a live gazetteer.
* Alerts only cover US (NWS) and Canada (ECCC).
* IP geolocation needs network for the first two steps; without it the
  timezone/city fallback still works, and Winnipeg remains the final fallback.
* OSC 52 clipboard copy depends on terminal support; it silently does nothing
  in terminals that block clipboard escapes.
* The model backend is narration-only; it never computes the cross-check. A
  native tool-calling loop was left out on purpose.
* RainViewer's free public API is fine for personal use; check its terms
  before heavy or commercial use.
