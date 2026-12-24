//! Application state, key handling and the (synchronous) logic that reacts
//! to async events. Network work happens in `main.rs`; the app only asks for
//! it via `Action`s.

use std::path::PathBuf;
use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::crossterm::event::KeyEventKind;

use crate::ai::tools::ToolContext;
use crate::ai::{Briefing, Intelligence};
use crate::api::alerts::{Alert, AlertsResult};
use crate::api::open_meteo::{GeocodeResult, WeatherData};
use crate::config::{Config, SavedLocation};
use crate::crosscheck::{self, CrossCheck, RadarCheck};
use crate::radar::{self, RadarAnalysis, RadarView, SampledFrame, GRID_COLS, GRID_ROWS};
use crate::sources::{ChainResult, ForecastSource, SourceInfo, Tier};
use crate::units::Units;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Radar,
    Briefing,
    Alerts,
    Help,
}

impl Tab {
    pub const ALL: [Tab; 5] = [Tab::Dashboard, Tab::Radar, Tab::Briefing, Tab::Alerts, Tab::Help];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Radar => "Radar",
            Tab::Briefing => "Briefing",
            Tab::Alerts => "Alerts",
            Tab::Help => "Help",
        }
    }

    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Tab {
        Tab::ALL[i % Tab::ALL.len()]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    LocationPicker,
    AddLocation,
}

#[derive(Debug, Clone)]
pub enum LoadState {
    Loading,
    Ready,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct LocationData {
    pub weather: WeatherData,
    pub alerts: Vec<Alert>,
    pub alerts_note: Option<String>,
    pub alerts_error: Option<String>,
    pub alerts_checked: bool,
    pub weather_stale: bool,
    pub alerts_stale: bool,
    pub briefing: Briefing,
    /// Source of the displayed `weather` data (the trusted primary).
    pub source: SourceInfo,
    /// Every source that answered for this location (official first).
    pub all_sources: Vec<ForecastSource>,
    /// Sources that failed or were unavailable, with the reason.
    pub source_errors: Vec<(SourceInfo, String)>,
    /// Official vs third-party comparison and trust decision.
    pub crosscheck: CrossCheck,
}

#[derive(Debug)]
pub struct RadarState {
    pub view: RadarView,
    pub frames: Vec<SampledFrame>,
    pub index: usize,
    pub analysis: Option<RadarAnalysis>,
    pub playing: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// True once at least one radar fetch finished for the current view.
    pub ready: bool,
    pub last_request_s: i64,
    /// Source of the loaded radar frames.
    pub source: Option<SourceInfo>,
    /// Radar coverage cross-check (official GeoMet vs RainViewer).
    pub xcheck: Option<RadarCheck>,
}

impl RadarState {
    pub fn new(view: RadarView, playing: bool) -> Self {
        RadarState {
            view,
            frames: Vec::new(),
            index: 0,
            analysis: None,
            playing,
            loading: false,
            error: None,
            ready: false,
            last_request_s: 0,
            source: None,
            xcheck: None,
        }
    }
}

/// A request for the radar worker.
#[derive(Debug, Clone)]
pub struct RadarRequest {
    pub loc: SavedLocation,
    pub view: RadarView,
    /// Prefer official GeoMet radar when it covers the view.
    pub official_first: bool,
}

/// Result from the radar worker.
#[derive(Debug, Clone)]
pub struct RadarReady {
    pub frames: Vec<SampledFrame>,
    pub source: SourceInfo,
    pub xcheck: Option<RadarCheck>,
}

#[derive(Debug)]
pub enum Action {
    Quit,
    FetchData,
    Model,
    Radar(RadarRequest),
    SaveConfig,
    Geocode(String),
    RefreshRadar,
}

#[derive(Debug)]
pub enum AppEvent {
    Key(KeyEvent),
    Resize(u16, u16),
    Refreshed {
        loc_key: String,
        seq: u64,
        weather: Result<ChainResult, String>,
        alerts: Result<(AlertsResult, bool), String>,
    },
    Model {
        loc_key: String,
        seq: u64,
        briefing: Briefing,
    },
    Radar {
        loc_key: String,
        view: RadarView,
        result: Result<RadarReady, String>,
    },
    Geocode {
        query: String,
        result: Result<Vec<GeocodeResult>, String>,
    },
    Tick(i64),
}

pub struct App {
    pub config_path: PathBuf,
    pub config: Config,
    pub intel: Arc<Intelligence>,
    pub loc_index: usize,
    pub tab: Tab,
    pub mode: InputMode,
    pub data: Option<LocationData>,
    pub load_state: LoadState,
    pub radar: RadarState,
    pub status: String,
    pub briefing_scroll: u16,
    pub alerts_scroll: u16,
    pub picker_index: usize,
    pub add_query: String,
    pub add_busy: bool,
    pub quit: bool,
    pub spinner: usize,
    pub seq: u64,
    pub model_waiting: bool,
    pub refresh_due_s: i64,
    anim_accum_ms: i64,
    actions: Vec<Action>,
}

impl App {
    pub fn new(config_path: PathBuf, config: Config, intel: Arc<Intelligence>) -> Self {
        let loc = config.locations[0].clone();
        let view = RadarView::new(loc.latitude, loc.longitude, config.radar_zoom);
        let playing = config.radar_loop;
        let mut app = App {
            config_path,
            loc_index: 0,
            intel,
            tab: Tab::Dashboard,
            mode: InputMode::Normal,
            data: None,
            load_state: LoadState::Loading,
            radar: RadarState::new(view, playing),
            status: String::new(),
            briefing_scroll: 0,
            alerts_scroll: 0,
            picker_index: 0,
            add_query: String::new(),
            add_busy: false,
            quit: false,
            spinner: 0,
            seq: 1,
            model_waiting: false,
            refresh_due_s: 0,
            anim_accum_ms: 0,
            actions: Vec::new(),
            config,
        };
        app.actions.push(Action::FetchData);
        app.request_radar();
        app
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    pub fn active_location(&self) -> &SavedLocation {
        &self.config.locations[self.loc_index.min(self.config.locations.len() - 1)]
    }

    pub fn units(&self) -> Units {
        Units::for_location(self.config.units, self.active_location())
    }

    pub fn tool_ctx(&self) -> Option<ToolContext<'_>> {
        let data = self.data.as_ref()?;
        Some(ToolContext {
            location: self.active_location(),
            units: self.units(),
            weather: &data.weather,
            alerts: &data.alerts,
            alerts_note: data.alerts_note.as_deref(),
            radar: self.radar.analysis.as_ref(),
            source: Some(data.source),
            crosscheck: Some(&data.crosscheck),
            radar_source: self.radar.source,
            now_unix: data.weather.now_unix(),
        })
    }

    fn request_radar(&mut self) {
        let req = RadarRequest {
            loc: self.active_location().clone(),
            view: self.radar.view,
            official_first: self.config.official_first,
        };
        self.radar.loading = true;
        self.radar.error = None;
        self.radar.last_request_s = crate::api::now_unix();
        self.actions.push(Action::Radar(req));
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.briefing_scroll = 0;
        self.alerts_scroll = 0;
    }

    pub fn set_location(&mut self, idx: usize) {
        if idx >= self.config.locations.len() {
            return;
        }
        self.loc_index = idx;
        self.data = None;
        self.load_state = LoadState::Loading;
        self.seq += 1;
        self.model_waiting = false;
        self.briefing_scroll = 0;
        self.alerts_scroll = 0;
        let loc = self.config.locations[idx].clone();
        self.radar = RadarState::new(
            RadarView::new(loc.latitude, loc.longitude, self.config.radar_zoom),
            self.config.radar_loop,
        );
        self.actions.push(Action::FetchData);
        self.request_radar();
    }

    // ---------- Event application ----------

    pub fn apply_refreshed(
        &mut self,
        loc_key: String,
        seq: u64,
        weather: Result<ChainResult, String>,
        alerts: Result<(AlertsResult, bool), String>,
    ) {
        if loc_key != self.active_location().key() || seq != self.seq {
            return;
        }
        let chain = match weather {
            Ok(c) if !c.sources.is_empty() => c,
            Ok(c) => {
                let msg = c
                    .errors
                    .iter()
                    .map(|(s, e)| format!("{}: {e}", s.short))
                    .collect::<Vec<_>>()
                    .join(" | ");
                let msg = if msg.is_empty() { "no source returned data".to_string() } else { msg };
                self.handle_refresh_failure(msg, alerts);
                return;
            }
            Err(e) => {
                self.handle_refresh_failure(e, alerts);
                return;
            }
        };
        let now = crate::api::now_unix();
        let radar_check = self.radar.xcheck.clone();
        let cc = crosscheck::build_crosscheck(&chain.sources, radar_check.as_ref(), now);
        // Trust policy: crosscheck.preferred wins (official, unless stale and third-party fresh).
        let preferred = cc.preferred;
        let primary = preferred
            .and_then(|p| chain.sources.iter().find(|s| s.source.id == p.id))
            .unwrap_or(&chain.sources[0]);
        let (old_alerts, old_note, old_err, checked) = match self.data.take() {
            Some(d) => (d.alerts, d.alerts_note, d.alerts_error, d.alerts_checked),
            None => (Vec::new(), None, None, false),
        };
        let source = primary.source;
        let stale = primary.stale;
        let empty_brief = Briefing {
            source: crate::ai::BriefSource::Rules,
            headline: String::new(),
            next12h: String::new(),
            commute: String::new(),
            flags: Vec::new(),
            radar_hint: String::new(),
            generated_at: 0,
            note: None,
            crosscheck: Vec::new(),
        };
        self.data = Some(LocationData {
            weather: primary.data.clone(),
            alerts: old_alerts,
            alerts_note: old_note,
            alerts_error: old_err,
            alerts_checked: checked,
            weather_stale: stale,
            alerts_stale: false,
            briefing: empty_brief,
            source,
            all_sources: chain.sources.clone(),
            source_errors: chain.errors.clone(),
            crosscheck: cc,
        });
        self.load_state = LoadState::Ready;
        self.refresh_due_s = crate::api::now_unix() + self.config.refresh_secs as i64;
        let official_err = chain
            .errors
            .iter()
            .find(|(s, _)| s.tier == Tier::Official)
            .map(|(s, e)| format!("{} unavailable ({e})", s.short));
        if stale {
            self.status = format!("Offline: showing cached weather ({})", source.tag());
        } else if source.tier == Tier::ThirdParty {
            self.status = match official_err {
                Some(oe) => format!("{oe}; using {} (third-party fallback)", source.tag()),
                None => format!("Using {} (third-party)", source.tag()),
            };
        } else if self.status.starts_with("Refreshing") || self.status.starts_with("Weather refresh failed") || self.status.starts_with("Official source unavailable") || self.status.starts_with("Using ") {
            self.status.clear();
        }
        self.apply_alerts_result(alerts);
        self.after_data_change(true);
    }

    fn handle_refresh_failure(&mut self, e: String, alerts: Result<(AlertsResult, bool), String>) {
        if self.data.is_some() {
            self.status = format!("Weather refresh failed: {e}");
            self.apply_alerts_result(alerts);
            self.recompute_briefing();
        } else {
            self.load_state = LoadState::Error(e);
            self.status = "Could not load weather. Press r to retry.".into();
        }
    }

    fn apply_alerts_result(&mut self, alerts: Result<(AlertsResult, bool), String>) {
        if let Some(d) = self.data.as_mut() {
            match alerts {
                Ok((res, stale)) => {
                    d.alerts = res.alerts;
                    d.alerts_note = res.note;
                    d.alerts_stale = stale;
                    d.alerts_error = None;
                    d.alerts_checked = true;
                }
                Err(e) => {
                    d.alerts_error = Some(e);
                }
            }
        }
    }

    /// Recompute the rule-based briefing after weather/alerts changed, and ask
    /// the model for a rewrite when one is configured.
    fn after_data_change(&mut self, new_weather: bool) {
        self.recompute_briefing();
        if new_weather {
            self.model_waiting = false;
        }
        self.request_model_if_needed();
    }

    fn request_model_if_needed(&mut self) {
        if self.intel.has_model() && !self.model_waiting && self.data.is_some() {
            self.model_waiting = true;
            self.actions.push(Action::Model);
        }
    }

    pub fn recompute_briefing(&mut self) {
        let b = match self.tool_ctx() {
            Some(ctx) => self.intel.rules(&ctx),
            None => return,
        };
        if let Some(d) = self.data.as_mut() {
            // Keep model-written text if a model result is already shown for
            // this data, but refresh the radar hint when it was rule-based.
            if d.briefing.edited_by_model() {
                if !self.radar.analysis.is_some() {
                    d.briefing.radar_hint = b.radar_hint;
                }
            } else {
                d.briefing = b;
            }
        }
    }

    pub fn apply_model(&mut self, loc_key: String, seq: u64, briefing: Briefing) {
        if loc_key != self.active_location().key() || seq != self.seq {
            return;
        }
        self.model_waiting = false;
        if let Some(d) = self.data.as_mut() {
            d.briefing = briefing;
        }
    }

    pub fn apply_radar(&mut self, loc_key: String, view: RadarView, result: Result<RadarReady, String>) {
        if loc_key != self.active_location().key() || view != self.radar.view {
            return;
        }
        match result {
            Ok(ready) => {
                self.radar.frames = ready.frames;
                self.radar.index = self.radar.frames.len().saturating_sub(1);
                let loc = self.active_location();
                self.radar.analysis = radar::analyze(&self.radar.frames, loc.latitude, loc.longitude);
                self.radar.loading = false;
                self.radar.error = None;
                self.radar.ready = true;
                self.radar.last_request_s = crate::api::now_unix();
                self.radar.source = Some(ready.source);
                self.radar.xcheck = ready.xcheck.clone();
                // Recompute the source cross-check with the radar coverage field included.
                if let Some(d) = self.data.as_mut() {
                    let cc = crosscheck::build_crosscheck(&d.all_sources, ready.xcheck.as_ref(), crate::api::now_unix());
                    d.crosscheck = cc;
                }
                // A model briefing already shown keeps its text but gets fresh cross-check lines.
                let lines = match self.tool_ctx() {
                    Some(ctx) => crate::ai::rules::crosscheck_lines(&ctx),
                    None => Vec::new(),
                };
                if let Some(d) = self.data.as_mut() {
                    if d.briefing.edited_by_model() {
                        d.briefing.crosscheck = lines;
                    }
                }
                self.recompute_briefing();
                // The radar hint improved: let the model rewrite with radar data.
                if self.intel.has_model() && !self.model_waiting {
                    self.model_waiting = true;
                    self.actions.push(Action::Model);
                }
            }
            Err(e) => {
                self.radar.loading = false;
                self.radar.error = Some(e);
            }
        }
    }

    pub fn apply_geocode(&mut self, query: String, result: Result<Vec<GeocodeResult>, String>) {
        self.add_busy = false;
        match result {
            Ok(list) => {
                let Some(first) = list.into_iter().next() else {
                    self.status = format!("No place found for \"{query}\"");
                    return;
                };
                let new_loc = SavedLocation {
                    name: first.name,
                    region: first.admin1,
                    country: first.country,
                    country_code: first.country_code,
                    latitude: first.latitude,
                    longitude: first.longitude,
                    timezone: first.timezone,
                };
                let key = new_loc.key();
                let existing = self.config.locations.iter().position(|l| l.key() == key);
                let idx = match existing {
                    Some(i) => i,
                    None => {
                        let label = new_loc.label();
                        self.config.locations.push(new_loc);
                        self.actions.push(Action::SaveConfig);
                        self.status = format!("Added {label}");
                        self.config.locations.len() - 1
                    }
                };
                self.mode = InputMode::Normal;
                self.add_query.clear();
                self.set_tab(Tab::Dashboard);
                self.set_location(idx);
            }
            Err(e) => {
                self.status = format!("Location search failed: {e}");
            }
        }
    }

    pub fn on_tick(&mut self, now_ms: i64) {
        self.spinner = self.spinner.wrapping_add(1);
        // Radar animation: advance frames asynchronously w.r.t. input handling.
        if self.radar.playing
            && self.tab == Tab::Radar
            && !self.radar.loading
            && self.radar.frames.len() > 1
        {
            self.anim_accum_ms += 250;
            if self.anim_accum_ms >= 450 {
                self.anim_accum_ms = 0;
                self.radar.index = (self.radar.index + 1) % self.radar.frames.len();
            }
        } else {
            self.anim_accum_ms = 0;
        }
        let now_s = now_ms / 1000;
        if self.refresh_due_s != 0 && now_s >= self.refresh_due_s && !matches!(self.load_state, LoadState::Loading) {
            self.refresh_due_s = now_s + self.config.refresh_secs as i64;
            self.actions.push(Action::FetchData);
        }
        if self.radar.ready
            && !self.radar.loading
            && now_s - self.radar.last_request_s >= self.config.radar_refresh_secs as i64
        {
            self.request_radar();
        }
    }

    // ---------- Key handling ----------

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            self.quit = true;
            return;
        }
        match self.mode {
            InputMode::AddLocation => self.key_add_location(key),
            InputMode::LocationPicker => self.key_picker(key),
            InputMode::Normal => self.key_normal(key),
        }
    }

    fn key_normal(&mut self, key: KeyEvent) {
        let km = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('1') => self.set_tab(Tab::Dashboard),
            KeyCode::Char('2') => self.set_tab(Tab::Radar),
            KeyCode::Char('3') => self.set_tab(Tab::Briefing),
            KeyCode::Char('4') => self.set_tab(Tab::Alerts),
            KeyCode::Char('5') | KeyCode::Char('?') => self.set_tab(Tab::Help),
            KeyCode::Tab => self.set_tab(Tab::from_index(self.tab.index() + 1)),
            KeyCode::BackTab => self.set_tab(Tab::from_index(self.tab.index() + Tab::ALL.len() - 1)),
            KeyCode::Char('r') => {
                self.actions.push(Action::FetchData);
                self.actions.push(Action::RefreshRadar);
                self.status = "Refreshing…".into();
            }
            KeyCode::Char('l') => {
                self.mode = InputMode::LocationPicker;
                self.picker_index = self.loc_index;
                self.status = "Select a location: Enter use · a add · x remove · Esc cancel".into();
            }
            KeyCode::Char('n') => {
                let next = (self.loc_index + 1) % self.config.locations.len();
                self.set_location(next);
            }
            KeyCode::Char('p') => {
                let prev = (self.loc_index + self.config.locations.len() - 1) % self.config.locations.len();
                self.set_location(prev);
            }
            _ => match self.tab {
                Tab::Radar => self.key_radar(key, km),
                Tab::Briefing => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.briefing_scroll = self.briefing_scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => self.briefing_scroll = self.briefing_scroll.saturating_add(1),
                    KeyCode::PageUp => self.briefing_scroll = self.briefing_scroll.saturating_sub(8),
                    KeyCode::PageDown => self.briefing_scroll = self.briefing_scroll.saturating_add(8),
                    _ => {}
                },
                Tab::Alerts => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.alerts_scroll = self.alerts_scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => self.alerts_scroll = self.alerts_scroll.saturating_add(1),
                    KeyCode::PageUp => self.alerts_scroll = self.alerts_scroll.saturating_sub(8),
                    KeyCode::PageDown => self.alerts_scroll = self.alerts_scroll.saturating_add(8),
                    _ => {}
                },
                _ => {}
            },
        }
    }

    fn key_radar(&mut self, key: KeyEvent, shift: bool) {
        let mut changed = false;
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.radar.view.pan(-2, 0);
                changed = true;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.radar.view.pan(2, 0);
                changed = true;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.radar.view.pan(0, 1);
                changed = true;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.radar.view.pan(0, -1);
                changed = true;
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                self.radar.view.zoom_in();
                changed = true;
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                self.radar.view.zoom_out();
                changed = true;
            }
            KeyCode::Char('c') => {
                let loc = self.active_location();
                self.radar.view.recenter(loc.latitude, loc.longitude);
                changed = true;
            }
            KeyCode::Char(' ') => {
                self.radar.playing = !self.radar.playing;
                self.anim_accum_ms = 0;
            }
            KeyCode::Char(',') => {
                self.radar.playing = false;
                if !self.radar.frames.is_empty() {
                    self.radar.index = (self.radar.index + self.radar.frames.len() - 1) % self.radar.frames.len();
                }
            }
            KeyCode::Char('.') => {
                self.radar.playing = false;
                if !self.radar.frames.is_empty() {
                    self.radar.index = (self.radar.index + 1) % self.radar.frames.len();
                }
            }
            KeyCode::Home => {
                self.radar.playing = false;
                self.radar.index = 0;
            }
            KeyCode::End => {
                self.radar.playing = false;
                self.radar.index = self.radar.frames.len().saturating_sub(1);
            }
            _ => {}
        }
        let _ = shift;
        if changed {
            // The old frames are for the old view: drop them so the user never
            // reads a stale picture with the wrong center or scale.
            self.radar.frames.clear();
            self.radar.analysis = None;
            self.radar.ready = false;
            self.radar.index = 0;
            self.request_radar();
        }
    }

    fn key_picker(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                self.status.clear();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.picker_index = self.picker_index.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.picker_index = (self.picker_index + 1).min(self.config.locations.len() - 1);
            }
            KeyCode::Enter => {
                let idx = self.picker_index.min(self.config.locations.len() - 1);
                self.mode = InputMode::Normal;
                self.status.clear();
                self.set_location(idx);
            }
            KeyCode::Char('a') => {
                self.mode = InputMode::AddLocation;
                self.add_query.clear();
                self.add_busy = false;
                self.status = "Type a place name and press Enter (Esc cancels)".into();
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if self.config.locations.len() <= 1 {
                    self.status = "Cannot remove the last saved location".into();
                    return;
                }
                let idx = self.picker_index.min(self.config.locations.len() - 1);
                let removed = self.config.locations.remove(idx);
                self.actions.push(Action::SaveConfig);
                self.status = format!("Removed {}", removed.name);
                self.picker_index = idx.min(self.config.locations.len() - 1);
                if idx < self.loc_index {
                    self.loc_index -= 1;
                } else if idx == self.loc_index {
                    self.loc_index = self.loc_index.min(self.config.locations.len() - 1);
                    let keep = self.loc_index;
                    self.loc_index = 0;
                    self.set_location(keep);
                }
            }
            _ => {}
        }
    }

    fn key_add_location(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::LocationPicker;
                self.status = "Select a location: Enter use · a add · x remove · Esc cancel".into();
            }
            KeyCode::Backspace => {
                self.add_query.pop();
            }
            KeyCode::Enter => {
                let q = self.add_query.trim().to_string();
                if q.is_empty() || self.add_busy {
                    return;
                }
                self.add_busy = true;
                self.status = format!("Searching for \"{q}\"…");
                self.actions.push(Action::Geocode(q));
            }
            KeyCode::Char(c) if !self.add_busy => {
                if self.add_query.chars().count() < 48 && (c.is_alphanumeric() || " -.'".contains(c)) {
                    self.add_query.push(c);
                }
            }
            _ => {}
        }
    }
}

/// Grid size used for radar sampling (the UI crops it to the terminal area).
pub fn radar_grid() -> (usize, usize) {
    (GRID_COLS, GRID_ROWS)
}
