# weather-tui

A keyboard-driven weather app for the terminal, written in Rust with
[ratatui](https://ratatui.rs). It shows current conditions, hourly and 7-day
forecasts, official alerts, a live precipitation radar you can pan and zoom,
and a built-in (under-the-hood) intelligence layer that turns the data into a
short plain-language briefing.

No API keys, no sign-up, no paid services. Runs offline-safe: the last good
data is cached on disk and shown with a `CACHED (offline)` marker when the
network is down.

```
cargo build --release
./target/release/weather-tui              # Winnipeg by default
./target/release/weather-tui "Brandon"    # geocode, save and open a place
./target/release/weather-tui --print      # text report, no TUI (pipe-friendly)
./target/release/weather-tui --help
```

## Keys

| Key | What it does |
| --- | --- |
| `1` `2` `3` `4` `5` / `Tab` | Dashboard · Radar · Briefing · Alerts · Help |
| `r` | Refresh weather, alerts and radar now |
| `l` | Saved locations: `Enter` use, `a` add by name, `x` remove, `Esc` cancel |
| `n` / `p` | Next / previous saved location |
| Radar tab | arrows or `hjkl` pan, `+`/`-` zoom, `space` play/pause loop, `,`/`.` step frames, `c` recenter, `Home`/`End` oldest/newest |
| Briefing / Alerts | `↑`/`↓`, `PgUp`/`PgDn` scroll |
| `q` / `Ctrl-C` | Quit |

## Data sources (free, no keys) and why

| Source | Used for | Why this one |
| --- | --- | --- |
| [Open-Meteo](https://open-meteo.com) (`api.open-meteo.com`, `geocoding-api.open-meteo.com`) | Current conditions, hourly, daily, geocoding | Free for non-commercial use, no key, global coverage, one request gives current + 7 days hourly + daily, and the geocoder returns country and timezone (needed for units and for picking the alert source) |
| [NWS](https://api.weather.gov) `alerts/active?point=` | Alerts for US locations | Official US alert feed, free, GeoJSON |
| [ECCC GeoMet](https://api.weather.gc.ca) `weather-alerts/items` | Alerts for Canadian locations | Official Environment Canada alerts as open data; we also filter by the alert's forecast-region polygon so a nearby polygon that does not cover your point is ignored |
| [RainViewer](https://www.rainviewer.com/api.html) (`api.rainviewer.com`) | Radar frame index + PNG tiles | Free public radar API with a global composite, frame timestamps for looping, and plain 256 px tiles that can be decoded and drawn as characters |

Only US and Canadian points have an alert feed here. For other countries the
Alerts tab says so instead of pretending there are no alerts.

## Units

`units = "auto"` (default) picks imperial for US locations (US country code)
and metric everywhere else. Manitoba gets °C, km/h, km, mm, cm and hPa.
Snow is always fetched in cm and rain in mm; conversion happens at display
time. Force it with `units = "metric"` or `units = "imperial"`.

## Configuration

`~/.config/weather-tui/config.toml` (override with `--config` or
`WEATHER_TUI_CONFIG`). It is created on first change (for example when you add
a location); a missing file just means defaults + Winnipeg.

```toml
units = "auto"            # auto | metric | imperial
refresh_secs = 600        # weather refresh (30..86400)
radar_refresh_secs = 300  # radar index + frame refresh
radar_zoom = 2            # 0 = 960 km wide, each step halves the ground distance per cell (max 5)
radar_loop = true

[[locations]]
name = "Winnipeg"
region = "Manitoba"
country = "Canada"
country_code = "CA"
latitude = 49.8951
longitude = -97.1384
timezone = "America/Winnipeg"

[ai]
backend = "auto"                    # auto | rules | model
base_url = "http://127.0.0.1:11434/v1"
model = ""                          # e.g. "llama3.2"; empty = rule-based only
api_key_env = "WEATHER_TUI_AI_KEY"  # optional, for hosted OpenAI-compatible endpoints
timeout_secs = 25
```

Cache: `~/.cache/weather-tui/` (override with `WEATHER_TUI_CACHE`).
TTL: forecast 10 min, alerts 5 min, radar index 5 min. Radar tiles are cached
in memory per session. `--no-ai` disables the model for one run without
touching the config file.

## Architecture

```
src/
  main.rs          entry point: CLI, TUI event loop, async workers, --print mode
  app.rs           state machine: tabs, keys, popups, applying async events
  ui/mod.rs        all ratatui drawing (pure functions of &App)
  config.rs        config.toml load/save, saved locations
  units.rs         unit system choice + formatting, compass words
  wmo.rs           WMO weather code -> text and single-width glyph
  cache.rs         JSON disk cache with TTL and stale fallback
  api/
    open_meteo.rs  forecast + geocoding client and parser (raw -> domain model)
    alerts.rs      NWS and ECCC clients, parsers, point-in-polygon filter
    rainviewer.rs  radar index, PNG tile decode (png crate) -> RGBA
  radar.rs         Web Mercator sampling onto a 96x26 cell grid, level
                   classification, coarse-grid motion estimate, track/ETA math
  ai/
    tools.rs       tool registry: 6 tools with name, description, JSON schema, handler
    rules.rs       deterministic engine: headline, next 12 h, commute, flags, radar hint
    backend.rs     ModelBackend trait + OpenAI-compatible HTTP backend
    mod.rs         Intelligence: rules first, optional model narration, validation, fallback
```

### Concurrency model

One tokio runtime, one UI loop. Blocking terminal input runs on its own OS
thread and forwards key/resize events into an unbounded channel. Network work
is split into independent tasks that report back through the same channel:

* **Weather refresh task** - one per refresh/location change; fetched result
  carries `(loc_key, seq)` and is dropped if the user already moved on.
* **Radar worker** - owns the tile cache and radar index, receives the latest
  view over a `watch` channel (so bursts of pan/zoom keys collapse to the
  newest view), fetches all missing tiles concurrently (up to ~50 small PNGs
  per rebuild), samples frames, and sends them back. Animation is just an
  index tick in the UI loop, so it never blocks input.
* **Model task** - runs only when a model is configured. The rule-based
  briefing is shown immediately; the model rewrite replaces it when it
  arrives. Stale model results for an old location/sequence are ignored.

### Radar rendering

* View = center lat/lon + zoom. One terminal cell = `10 / 2^zoom` km on the
  ground, drawn as two half-block pixels (`▀`) with true-colour foreground and
  background, so a cell is roughly square in a normal terminal.
* For each half-cell the world pixel in Web Mercator is computed, mapped to a
  RainViewer tile at a tile zoom chosen so one tile pixel is about half a cell
  wide, and the RGBA value is stored. Drawing only reads that grid.
* Transparent pixels stay as the terminal background; there is no base map
  layer (see "Left open").
* `●` marks the saved location; it can be off-screen after panning (`c`
  recenters).
* **Motion**: the intensity grid is binned to 24x12 and matched against the
  previous frame over shifts of ±4 bins; the best shift gives a velocity in
  km/h. From the precipitation centroid and the velocity the analysis gives a
  direction, speed, an "is it heading for you" track class (`likely`,
  `possible`, `unlikely`) and an ETA.
* **Levels** (light..very heavy) are an approximation derived from tile pixel
  alpha bands plus a warm-colour boost. Use the picture for truth; the text
  summary is a guide.

### Built-in intelligence (under the hood, not a chat bot)

The user never talks to a model. On every data change the app runs the same
pipeline and shows plain results:

1. **Tool registry** (`ai/tools.rs`): `get_current`, `get_forecast`,
   `get_alerts`, `get_radar_summary`, `get_history`, `compute_trends`. Each has
   a name, description, JSON-schema parameters and a handler returning JSON
   (metric units). The registry is the single data interface.
2. **Rule engine** (`ai/rules.rs`): always runs. Calls the tools and produces
   the headline, "next 12 hours" narrative, commute/travel guidance, sorted
   hazard flags (cold, heat, gusts, snow, blowing snow, freezing rain, thunder,
   rain, fog, UV, official alerts) and the radar motion hint. Thresholds are
   constants at the top of the file.
3. **Model backend** (`ai/backend.rs`), optional: any OpenAI-compatible
   `/chat/completions` endpoint (Ollama, llama.cpp, LM Studio, vLLM, hosted).
   It receives the tool digest in the user's units plus the rule-based draft
   and must reply with JSON (`headline`, `next12h`, `commute`, `flags[]`,
   `radar_hint`). Replies are parsed, length-limited, and missing/empty
   sections fall back to the rules. Any transport or parse failure shows the
   rule-based briefing with a one-line note.

Trade-off: the model narrates deterministic tool output instead of driving a
native function-calling loop. That keeps behaviour reproducible, works with
small local models that are bad at tool calling, and means the app is fully
functional with no model at all. Adding a tool only touches `tools.rs` (plus
whatever consumes it).

## Tests

```
cargo test
```

77 tests: unit tests next to each module plus `tests/pipeline.rs`.
Coverage includes:

* parsing of captured API fixtures (Open-Meteo forecast + geocoding, NWS
  alerts, ECCC alerts), point-in-polygon filtering, PNG tile decoding,
  RainViewer index parsing, cache TTL/stale fallback, WMO codes, unit
  formatting for metric and imperial;
* Web Mercator round trip, tile selection, location marker placement,
  sampling a synthetic tile, level classification, motion estimation on
  synthetic shifts, track/ETA analysis;
* tool registry consistency and tool outputs, rule briefing sections, flag
  thresholds, model reply parsing, model failure/invalid-JSON fallback;
* rendering with ratatui `TestBackend`: dashboard (normal, loading, error,
  imperial), radar tab (coloured cells, marker, info, loading/error), briefing,
  alerts (full and empty), help, location popups, tiny terminal.

## Left open / possible next steps

* No base map under the radar (RainViewer tiles are transparent where there is
  no echo). ECCC GeoMet WMS or a static coastline layer could fill it in.
* Radar intensity classes are heuristic (see above); a calibrated palette per
  RainViewer colour scheme would make the text summary more exact.
* Alerts only cover US (NWS) and Canada (ECCC).
* The model backend is narration-only; a native tool-calling loop was left out
  on purpose (see trade-off above).
* RainViewer's free public API is fine for personal use; check its terms before
  heavy or commercial use.
