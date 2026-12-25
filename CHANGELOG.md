# Changelog

All notable changes to WeatherDeck are recorded here. The project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.0.2] - 2026-12-25

### Fixed

- Radar map underlay now draws Natural Earth 1:10m roads (denser at closer
  zoom) and ETOPO 2022 shaded terrain relief, embedded offline with no API
  key. The bedside radar frames reuse two existing palette slots for the new
  roads and relief, so the 17-colour format is unchanged.

## [0.0.1] - 2026-12-25

First public release of WeatherDeck.

### Added

- Full-screen terminal weather console with mouse and keyboard control,
  military console styling, seven tabs, and right-click menus on every panel.
- Live radar scope with a map underlay, range rings, zoom, pan, pin readout,
  past and forecast frames, and a clickable timeline scrubber. No sweep
  animation.
- Official sources first, with a second source as field-by-field cross-check:
  ECCC citypage and GeoMet (Canada), NWS (United States), Open-Meteo and
  RainViewer as cross-check and fallback.
- Weather alerts for Canada and the United States, plus personal watch rules
  for frost, wind, rain/snow starting, and temperature drop. Watch hits show
  in the banner, append to `notify.log`, and ring the terminal bell.
- Extra current conditions: gusts, humidity, dew point, pressure trend,
  visibility, UV index, AQHI for Canada, sunrise, sunset, day length, and moon
  phase.
- **Outlook** tab: wind compass dial with past wind shift, 24-hour
  temperature curve and precipitation bars, 7-day high/low range bars,
  rain/snow totals, yesterday comparison, sun and moon.
- **Sources** tab: station or grid origin for each source, freshness, and
  cross-check differences with reasons.
- Saved locations, remembered last location, units toggle, refresh now, auto
  refresh interval picker, text/HTML/clipboard export, and offline cache with
  a last-good marker.
- `--print`, `--locate`, `--config`, `--no-ai`, `--version`, and `--help`
  command-line options.
- Bedside display server (`--serve`) with `/api/state`, `/api/radar`, and
  `/api/radar/frame/<i>`, plus mDNS announcement on the local network.
- ESP32 bedside display firmware for the Freenove FNK0103B (2.8 inch ST7789
  touch display), with phone WiFi setup, discovery, settings page, touch
  calibration, and tabs for NOW, RADAR, HOURLY, WEEKLY, and WIFI.
- 3D-printable two-part case files in `hardware/case/` (two STL files, one
  3MF file, and print notes).
- MIT Licence, copyright Josh Lynes. The same licence covers the code and the
  case files.
