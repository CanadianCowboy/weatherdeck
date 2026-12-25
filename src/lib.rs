//! Weather TUI library: terminal weather app with live radar and a built-in
//! (hidden) intelligence layer.
//!
//! Modules:
//! * `config`  - saved locations, units, refresh intervals, AI settings
//! * `units`   - metric/imperial formatting chosen by country
//! * `wmo`     - WMO weather code descriptions and glyphs
//! * `cache`   - on-disk JSON cache with TTL and stale fallback
//! * `api`     - Open-Meteo, NWS, ECCC GeoMet, RainViewer clients
//! * `radar`   - Mercator sampling, motion estimate, radar analysis
//! * `ai`      - tool registry, rule engine, optional model backend
//! * `app`     - state, key handling, event application
//! * `ui`      - ratatui drawing

pub mod ai;
pub mod api;
pub mod app;
pub mod cache;
pub mod clipboard;
pub mod config;
pub mod dropdown;
pub mod hits;
pub mod locate;
pub mod mapdata;
pub mod mdns_announce;
pub mod outlook;
pub mod watch;
pub mod theme;
pub mod tactical;
pub mod crosscheck;
pub mod radar;
pub mod radar_fetch;
pub mod radar_image;
pub mod server;
pub mod sources;
pub mod ui;
pub mod units;
pub mod wmo;
