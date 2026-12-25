//! Application state, key handling and the (synchronous) logic that reacts
//! to async events. Network work happens in `main.rs`; the app only asks for
//! it via `Action`s.

use std::path::PathBuf;
use std::sync::Arc;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};

use crate::ai::tools::ToolContext;
use crate::ai::history::{History, Sample};
use crate::ai::{Briefing, Intelligence};
use crate::api::alerts::{Alert, AlertsResult};
use crate::api::aqhi::AqhiReading;
use crate::api::open_meteo::{GeocodeResult, WeatherData};
use crate::config::{Config, SavedLocation, ThemeSetting};
use crate::crosscheck::{self, CrossCheck, RadarCheck};
use crate::dropdown::{self, Dropdown, DropdownKind};
use crate::hits::{HitMap, HitTarget, PanelKind};
use crate::locate::{self, Detection};
use crate::radar::{self, RadarAnalysis, RadarView, SampledFrame, GRID_COLS, GRID_ROWS};
use crate::sources::{ChainResult, ForecastSource, SourceInfo, Tier};
use crate::units::Units;
use crate::watch::{self, Trigger, WatchKind, WatchRule};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Radar,
    Briefing,
    Alerts,
    Help,
    Outlook,
    Sources,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Dashboard,
        Tab::Radar,
        Tab::Briefing,
        Tab::Alerts,
        Tab::Help,
        Tab::Outlook,
        Tab::Sources,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Radar => "Radar",
            Tab::Briefing => "Briefing",
            Tab::Alerts => "Alerts",
            Tab::Help => "Help",
            Tab::Outlook => "Outlook",
            Tab::Sources => "Sources",
        }
    }

    /// Tab order for the header labels (keys 1..7).
    pub const LABEL_ORDER: [Tab; 7] = [
        Tab::Dashboard,
        Tab::Radar,
        Tab::Briefing,
        Tab::Alerts,
        Tab::Help,
        Tab::Outlook,
        Tab::Sources,
    ];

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
    RenameLocation(usize),
    ExportFolder,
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
    pub product: crate::config::RadarProduct,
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

#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: String,
    pub action: MenuAction,
}

/// Everything a context menu entry can do. Menu contents are computed from
/// the current state when the menu opens; the action carries its own data.
#[derive(Debug, Clone)]
pub enum MenuAction {
    None,
    Copy(String),
    SetOrigin { lat: f64, lon: f64 },
    ForecastAt { lat: f64, lon: f64 },
    ZoomIn,
    ZoomOut,
    Recenter,
    Refresh,
    RefreshRadar,
    ToggleLoop,
    ToggleSweep,
    ToggleTheme,
    SwitchLocation(usize),
    RenameLocation(usize),
    RemoveLocation(usize),
    AddLocation,
    OpenLocations,
    DetectLocation,
    OpenDropdown(DropdownKind),
    OpenExport,
    ExportFile { html: bool },
    CopyView,
    OpenWatch,
    OpenAlert(usize),
    ToggleAlert(usize),
    ExpandAllAlerts(bool),
    CopyAlert(usize),
    CopyAllAlerts,
    SelectHour(usize),
    SelectDay(usize),
    Scroll(i32),
    Tab(Tab),
    CloseMenu,
    ClosePopup,
}

#[derive(Debug, Clone)]
pub struct ContextMenu {
    /// Screen position where the right click happened.
    pub x: u16,
    pub y: u16,
    pub title: String,
    pub items: Vec<MenuItem>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct DragState {
    pub last_col: u16,
    pub last_row: u16,
    pub moved: bool,
    pub radar: bool,
}

/// Result of "forecast at point" (a pinned radar point or a map origin).
#[derive(Debug, Clone)]
pub struct PointForecast {
    pub lat: f64,
    pub lon: f64,
    pub label: String,
    pub loading: bool,
    pub source: Option<SourceInfo>,
    pub weather: Option<WeatherData>,
    pub crosscheck: Option<CrossCheck>,
    pub error: Option<String>,
    pub source_errors: Vec<(SourceInfo, String)>,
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
    CopyText(String),
    PointForecast { lat: f64, lon: f64, loc: SavedLocation },
    DetectLocation,
    SaveHistory,
    /// Write an exported text/HTML view to a file.
    SaveExport { path: PathBuf, content: String },
    /// Append one line to the notify log and ring the terminal bell.
    Notify { line: String },
}

#[derive(Debug)]
pub enum AppEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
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
    Point {
        lat: f64,
        lon: f64,
        result: Result<ChainResult, String>,
    },
    Located(Detection),
    Aqhi {
        loc_key: String,
        result: Result<Option<AqhiReading>, String>,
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
    // ---- tactical console / mouse state ----
    /// Wall clock in unix seconds, refreshed on every tick (header clocks).
    pub now_unix: i64,
    /// Radar sweep angle in degrees (0 = north, clockwise).
    pub sweep_deg: u16,
    /// Target under the mouse cursor (from the last drawn hit map).
    pub hover: Option<HitTarget>,
    /// Hit map of the last drawn frame.
    pub hits: HitMap,
    /// Radar grid window drawn in the last frame (for click/drag mapping).
    pub radar_geom: Option<crate::hits::RadarGeom>,
    pub hourly_scroll: usize,
    pub selected_hour: usize,
    pub selected_day: usize,
    pub selected_alert: Option<usize>,
    pub expanded_alerts: Vec<usize>,
    pub menu: Option<ContextMenu>,
    /// Open dropdown menu (controls strip), if any.
    pub dropdown: Option<Dropdown>,
    /// Pinned radar point (lat, lon).
    pub radar_pin: Option<(f64, f64)>,
    pub drag: Option<DragState>,
    pub point: Option<PointForecast>,
    pub help_scroll: u16,
    /// Cached map underlay raster for the current view + style.
    pub map_cache: Option<MapCacheEntry>,
    /// Refresh history across saved locations (for trends and change notes).
    pub history: History,
    /// Snapshot from the previous refresh of the active location.
    pub previous_sample: Option<Sample>,
    /// ECCC AQHI reading for the active location (Canada only).
    pub aqhi: Option<AqhiReading>,
    pub aqhi_error: Option<String>,
    aqhi_loc_key: String,
    /// Personal watch rule editor overlay.
    pub watch_open: bool,
    pub watch_sel: usize,
    /// Rule ids that fired on the last evaluation (re-arms when false).
    watch_fired: Vec<String>,
    /// Active watch triggers shown in the banner and alerts strip.
    pub triggers: Vec<Trigger>,
    /// Export folder prompt state.
    pub export_html: bool,
    pub export_dir_input: String,
}

/// Cached map underlay for one view/style combination.
#[derive(Debug, Clone)]
pub struct MapCacheEntry {
    pub key: (u64, u64, u8, crate::config::MapSetting),
    pub render: crate::mapdata::MapRender,
}

impl App {
    pub fn new(config_path: PathBuf, config: Config, intel: Arc<Intelligence>) -> Self {
        let loc_index = config
            .locations
            .iter()
            .position(|l| !config.last_location.is_empty() && l.key() == config.last_location)
            .unwrap_or(0);
        let loc = config.locations[loc_index].clone();
        let view = RadarView::new(loc.latitude, loc.longitude, config.radar_zoom);
        let playing = config.radar_loop;
        let mut app = App {
            config_path,
            loc_index,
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
            now_unix: crate::api::now_unix(),
            sweep_deg: 0,
            hover: None,
            hits: HitMap::new(),
            radar_geom: None,
            hourly_scroll: 0,
            selected_hour: 0,
            selected_day: 0,
            selected_alert: None,
            expanded_alerts: Vec::new(),
            menu: None,
            dropdown: None,
            radar_pin: None,
            drag: None,
            point: None,
            help_scroll: 0,
            map_cache: None,
            history: History::default(),
            previous_sample: None,
            aqhi: None,
            aqhi_error: None,
            aqhi_loc_key: String::new(),
            watch_open: false,
            watch_sel: 0,
            watch_fired: Vec::new(),
            triggers: Vec::new(),
            export_html: false,
            export_dir_input: String::new(),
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

    /// Weather payload with the richest derived fields (visibility, UV, past
    /// hours, yesterday daily entry). Falls back from the official primary to
    /// the cross-check source when the official payload leaves those blank.
    pub fn extras_weather(&self) -> Option<&WeatherData> {
        let d = self.data.as_ref()?;
        let rich = |w: &WeatherData| {
            crate::outlook::yesterday_day(w).is_some()
                || crate::outlook::visibility_m(w).is_some()
                || crate::outlook::uv_now(w).is_some()
        };
        if rich(&d.weather) {
            return Some(&d.weather);
        }
        d.all_sources
            .iter()
            .map(|s| &s.data)
            .find(|w| rich(w))
            .or(Some(&d.weather))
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
            history: Some(&self.history),
            previous: self.previous_sample.as_ref(),
        })
    }

    fn request_radar(&mut self) {
        let req = RadarRequest {
            loc: self.active_location().clone(),
            view: self.radar.view,
            product: self.config.radar_product,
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
        let key = self.config.locations[idx].key();
        if self.config.last_location != key {
            self.config.last_location = key;
            self.actions.push(Action::SaveConfig);
        }
        self.aqhi = None;
        self.aqhi_error = None;
        self.aqhi_loc_key.clear();
        self.triggers.clear();
        self.watch_fired.clear();
        self.data = None;
        self.load_state = LoadState::Loading;
        self.seq += 1;
        self.model_waiting = false;
        self.briefing_scroll = 0;
        self.alerts_scroll = 0;
        self.hourly_scroll = 0;
        self.selected_hour = 0;
        self.selected_day = 0;
        self.selected_alert = None;
        self.expanded_alerts.clear();
        self.radar_pin = None;
        self.point = None;
        self.menu = None;
        self.dropdown = None;
        self.help_scroll = 0;
        self.previous_sample = None;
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
        let now = crosscheck::reference_time(&chain.sources);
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
        // Previous snapshot for "what changed": in-session data first, else cached history.
        let baseline = self
            .data
            .as_ref()
            .map(|d| Sample::from_weather(&d.weather, d.weather.now_unix()))
            .or_else(|| self.history.last(&loc_key).cloned());
        let fresh_sample = Sample::from_weather(&primary.data, now);
        self.history.record(&loc_key, fresh_sample);
        self.previous_sample = baseline;
        self.actions.push(Action::SaveHistory);
        let empty_brief = Briefing {
            source: crate::ai::BriefSource::Rules,
            headline: String::new(),
            next12h: String::new(),
            commute: String::new(),
            changes: String::new(),
            history: String::new(),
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
        self.refresh_watch(true);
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
                Ok((mut res, stale)) => {
                    let now = crate::api::now_unix();
                    crate::api::alerts::sort_alerts_at(&mut res.alerts, now);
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

    pub fn apply_aqhi(&mut self, loc_key: String, result: Result<Option<AqhiReading>, String>) {
        if loc_key != self.active_location().key() {
            return;
        }
        self.aqhi_loc_key = loc_key;
        match result {
            Ok(v) => {
                self.aqhi = v;
                self.aqhi_error = None;
            }
            Err(e) => {
                self.aqhi = None;
                self.aqhi_error = Some(e);
            }
        }
    }

    /// Evaluate the personal watch rules against the current weather. New
    /// triggers queue a notify-log line and a terminal bell.
    pub fn refresh_watch(&mut self, notify_new: bool) {
        let Some(d) = self.data.as_ref() else {
            self.triggers.clear();
            return;
        };
        let u = self.units();
        let triggers = watch::evaluate(&self.config.watch, &d.weather, &u);
        let mut fresh: Vec<Trigger> = Vec::new();
        if notify_new {
            for t in &triggers {
                if !self.watch_fired.contains(&t.rule_id) {
                    fresh.push(t.clone());
                }
            }
        }
        if notify_new {
            let local = d.weather.unix_to_local(d.weather.now_unix()).format("%Y-%m-%d %H:%M").to_string();
            let place = self.active_location().label();
            for t in &fresh {
                self.actions.push(Action::Notify { line: watch::log_line(t, &place, &local) });
            }
            if let Some(t) = fresh.first() {
                self.status = format!("WATCH: {}", t.line());
            }
        }
        self.watch_fired = triggers.iter().map(|t| t.rule_id.clone()).collect();
        self.triggers = triggers;
    }

    fn watch_changed(&mut self) {
        self.actions.push(Action::SaveConfig);
        self.refresh_watch(false);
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
                    let now_ref = crosscheck::reference_time(&d.all_sources);
                    let cc = crosscheck::build_crosscheck(&d.all_sources, ready.xcheck.as_ref(), now_ref);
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

    /// Apply an auto-detection result: save it as the home station, select it
    /// and reload weather + radar for it.
    pub fn apply_located(&mut self, det: Detection) {
        let mut cfg = self.config.clone();
        let idx = locate::apply_detection(&mut cfg, &det);
        if idx != 0 {
            let loc = cfg.locations.remove(idx);
            cfg.locations.insert(0, loc);
        }
        self.config = cfg;
        self.set_location(0);
        self.status = det.note.clone();
        self.actions.push(Action::SaveConfig);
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
                    home: false,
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
        self.now_unix = now_ms / 1000;
        // The radar uses real frames over a map; there is no ticking sweep animation.
        self.sweep_deg = 0;
        // Radar animation: advance frames asynchronously w.r.t. input handling.
        if self.radar.playing
            && self.tab == Tab::Radar
            && !self.radar.loading
            && self.radar.frames.len() > 1
        {
            self.anim_accum_ms += 250;
            if self.anim_accum_ms >= self.config.anim_speed.frame_ms() {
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
        if self.menu.is_some() {
            self.key_menu(key);
            return;
        }
        if self.watch_open {
            self.key_watch(key);
            return;
        }
        if self.dropdown.is_some() {
            self.key_dropdown(key);
            return;
        }
        if self.mode == InputMode::Normal && self.point.is_some() && key.code == KeyCode::Esc {
            self.point = None;
            return;
        }
        match self.mode.clone() {
            InputMode::AddLocation => self.key_add_location(key),
            InputMode::LocationPicker => self.key_picker(key),
            InputMode::RenameLocation(idx) => self.key_rename(key, idx),
            InputMode::ExportFolder => self.key_export_folder(key),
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
            KeyCode::Char('6') => self.set_tab(Tab::Outlook),
            KeyCode::Char('7') => self.set_tab(Tab::Sources),
            KeyCode::Char('w') => {
                self.watch_open = true;
                self.watch_sel = self.watch_sel.min(self.config.watch.len().saturating_sub(1));
            }
            KeyCode::Char('x') => self.open_export_menu(),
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
            KeyCode::Char('t') => self.toggle_theme(),
            KeyCode::Char('d') => {
                self.status = "Detecting location…".into();
                self.actions.push(Action::DetectLocation);
            }
            KeyCode::Char(c) if DropdownKind::for_key(c).is_some() => {
                if let Some(kind) = DropdownKind::for_key(c) {
                    self.open_dropdown(kind);
                }
            }
            _ => match self.tab {
                Tab::Dashboard => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.scroll_active(-1),
                    KeyCode::Down | KeyCode::Char('j') => self.scroll_active(1),
                    KeyCode::Left => self.selected_hour = self.selected_hour.saturating_sub(1),
                    KeyCode::Right => self.selected_hour = (self.selected_hour + 1).min(23),
                    _ => {}
                },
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
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if self.data.as_ref().map(|d| !d.alerts.is_empty()).unwrap_or(false) {
                            let idx = self.selected_alert.unwrap_or(0).min(self.data.as_ref().map(|d| d.alerts.len() - 1).unwrap_or(0));
                            self.toggle_alert_expanded(idx);
                        }
                    }
                    _ => {}
                },
                Tab::Help => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.help_scroll = self.help_scroll.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => self.help_scroll = self.help_scroll.saturating_add(1),
                    _ => {}
                },
                Tab::Outlook => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.scroll_active(-1),
                    KeyCode::Down | KeyCode::Char('j') => self.scroll_active(1),
                    _ => {}
                },
                Tab::Sources => match key.code {
                    KeyCode::Up | KeyCode::Char('k') => self.scroll_active(-1),
                    KeyCode::Down | KeyCode::Char('j') => self.scroll_active(1),
                    _ => {}
                },
            },
        }
    }

    fn key_watch(&mut self, key: KeyEvent) {
        let len = self.config.watch.len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('w') => self.watch_open = false,
            KeyCode::Up | KeyCode::Char('k') => {
                self.watch_sel = self.watch_sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.watch_sel = (self.watch_sel + 1).min(len.saturating_sub(1));
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                if let Some(r) = self.config.watch.get_mut(self.watch_sel) {
                    r.enabled = !r.enabled;
                }
                self.watch_changed();
            }
            KeyCode::Char('+') | KeyCode::Char('=') => {
                if let Some(r) = self.config.watch.get_mut(self.watch_sel) {
                    r.threshold += r.kind.step();
                }
                let mut cfg = self.config.clone();
                cfg.sanitize();
                self.config.watch = cfg.watch;
                self.watch_changed();
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                if let Some(r) = self.config.watch.get_mut(self.watch_sel) {
                    r.threshold -= r.kind.step();
                }
                let mut cfg = self.config.clone();
                cfg.sanitize();
                self.config.watch = cfg.watch;
                self.watch_changed();
            }
            KeyCode::Char('a') => {
                let kind = WatchKind::ALL[len % WatchKind::ALL.len()];
                self.config.watch.push(WatchRule::new(kind));
                self.watch_sel = self.config.watch.len().saturating_sub(1);
                self.watch_changed();
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                if self.watch_sel < self.config.watch.len() {
                    self.config.watch.remove(self.watch_sel);
                    self.watch_sel = self.watch_sel.min(self.config.watch.len().saturating_sub(1));
                    self.watch_changed();
                }
            }
            _ => {}
        }
    }

    // ---------- Export ----------

    fn open_export_menu(&mut self) {
        self.dropdown = None;
        self.menu = Some(ContextMenu {
            x: 8,
            y: 8,
            title: "EXPORT VIEW".into(),
            items: vec![
                MenuItem { label: "Save as text file…".into(), action: MenuAction::ExportFile { html: false } },
                MenuItem { label: "Save as HTML file…".into(), action: MenuAction::ExportFile { html: true } },
                MenuItem { label: "Copy view to clipboard".into(), action: MenuAction::CopyView },
            ],
            selected: 0,
        });
    }

    fn open_export_folder(&mut self, html: bool) {
        self.export_html = html;
        self.export_dir_input = if self.config.export_dir.is_empty() {
            std::env::var("HOME").unwrap_or_else(|_| ".".into())
        } else {
            self.config.export_dir.clone()
        };
        self.mode = InputMode::ExportFolder;
        self.status = "Export folder: type a path, Enter saves, Esc cancels".into();
    }

    fn key_export_folder(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                self.status = "Export cancelled".into();
            }
            KeyCode::Backspace => {
                self.export_dir_input.pop();
            }
            KeyCode::Enter => {
                let dir_text = self.export_dir_input.trim().to_string();
                let dir = if dir_text.is_empty() { PathBuf::from(".") } else { PathBuf::from(&dir_text) };
                let ext = if self.export_html { "html" } else { "txt" };
                let stamp = match &self.data {
                    Some(d) => d.weather.current.time.format("%Y%m%d-%H%M").to_string(),
                    None => "view".into(),
                };
                let name = format!("weather-{}-{stamp}.{ext}", slug(&self.active_location().name));
                let path = dir.join(name);
                let content = if self.export_html { self.export_html() } else { self.export_text() };
                self.config.export_dir = dir_text.clone();
                self.actions.push(Action::SaveConfig);
                self.actions.push(Action::SaveExport { path: path.clone(), content });
                self.mode = InputMode::Normal;
                self.status = format!("Saving {}", path.display());
            }
            KeyCode::Char(c) => {
                if self.export_dir_input.chars().count() < 160 && (c.is_alphanumeric() || " /._-~:\\".contains(c)) {
                    self.export_dir_input.push(c);
                }
            }
            _ => {}
        }
    }

    /// Plain-text snapshot of the current view (used by export and clipboard).
    pub fn export_text(&self) -> String {
        let loc = self.active_location();
        let u = self.units();
        let mut out = String::new();
        out.push_str(&format!("Weather TUI view — {} ({:.4}, {:.4}) · units {}\n", loc.label(), loc.latitude, loc.longitude, u.temp_unit()));
        if let Some(d) = &self.data {
            out.push_str(&format!(
                "Observed {} local · source {} · {}\n",
                d.weather.current.time.format("%Y-%m-%d %H:%M"),
                d.source.label(),
                if d.weather_stale { "CACHED (offline)" } else { "live" }
            ));
            out.push_str(&format!("CURRENT\n  {}\n", self.current_text()));
            let ow = self.extras_weather().unwrap_or(&d.weather);
            for line in crate::outlook::outlook_lines(ow, Some(&d.weather), &u) {
                out.push_str(&format!("  {line}\n"));
            }
            if let Some(a) = &self.aqhi {
                out.push_str(&format!("  AQHI {:.1} ({}) · {}\n", a.value, crate::outlook::aqhi_category(a.value).0, a.station));
            }
            out.push('\n');
            out.push_str(&self.hourly_table());
            out.push('\n');
            out.push_str(&self.daily_table());
            out.push('\n');
            out.push_str(&self.briefing_text());
            out.push('\n');
            out.push_str(&self.sources_text());
            out.push('\n');
            out.push_str("ALERTS\n");
            if d.alerts.is_empty() {
                out.push_str("  No active alerts.\n");
            } else {
                for a in &d.alerts {
                    out.push_str(&format_alert(a));
                }
            }
            if !self.triggers.is_empty() {
                out.push_str("WATCH TRIGGERS\n");
                for t in &self.triggers {
                    out.push_str(&format!("  {}\n", t.line()));
                }
            }
            out.push('\n');
            out.push_str(&self.radar_summary_text());
        } else {
            out.push_str("No weather data loaded.\n");
        }
        out
    }

    /// Self-contained HTML snapshot of the current view.
    pub fn export_html(&self) -> String {
        let loc = self.active_location();
        let title = format!("Weather TUI — {}", loc.label());
        let body = self.export_text();
        format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><title>{}</title>\n<style>body{{background:#0a0804;color:#ffb000;font-family:ui-monospace,Menlo,Consolas,monospace;padding:24px;line-height:1.45}}h1{{color:#ffe096;font-size:1.25rem;letter-spacing:.08em}}pre{{white-space:pre-wrap;word-break:break-word;background:#140f06;border:1px solid #885a00;padding:16px}}</style></head>\n<body><h1>{}</h1><pre>{}</pre></body></html>\n",
            html_escape(&title),
            html_escape(&title),
            html_escape(&body)
        )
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
            self.invalidate_radar();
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
                let idx = self.picker_index.min(self.config.locations.len() - 1);
                self.remove_location(idx);
            }
            KeyCode::Char('d') => {
                self.mode = InputMode::Normal;
                self.status = "Detecting location…".into();
                self.actions.push(Action::DetectLocation);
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

    // ---------- Mouse, menus, radar pins, point forecasts ----------

    fn toggle_theme(&mut self) {
        self.config.theme = match self.config.theme {
            ThemeSetting::Amber => ThemeSetting::Green,
            ThemeSetting::Green => ThemeSetting::Amber,
        };
        self.status = format!("Theme: {:?}", self.config.theme);
    }

    /// Return the map underlay raster for the current radar view and style,
    /// recomputing it only when the view or the map style changed.
    pub fn ensure_map_layer(&mut self) -> &crate::mapdata::MapRender {
        let key = (
            self.radar.view.center_lat.to_bits(),
            self.radar.view.center_lon.to_bits(),
            self.radar.view.zoom,
            self.config.map,
        );
        let stale = self.map_cache.as_ref().map(|c| c.key != key).unwrap_or(true);
        if stale {
            let render = crate::mapdata::embedded().render(
                &self.radar.view,
                GRID_COLS,
                GRID_ROWS,
                self.config.map,
            );
            self.map_cache = Some(MapCacheEntry { key, render });
        }
        &self.map_cache.as_ref().expect("map cache filled above").render
    }

    pub fn current_frame(&self) -> Option<&SampledFrame> {
        if self.radar.frames.is_empty() {
            None
        } else {
            self.radar.frames.get(self.radar.index.min(self.radar.frames.len() - 1))
        }
    }

    /// Drop the radar frames of the old view and request new ones.
    fn invalidate_radar(&mut self) {
        self.radar.frames.clear();
        self.radar.analysis = None;
        self.radar.ready = false;
        self.radar.index = 0;
        self.radar.xcheck = None;
        self.radar.source = None;
        self.request_radar();
    }

    /// Pin a radar grid cell, store its coordinates and show the cell readout.
    pub fn pin_at_cell(&mut self, col: usize, row: usize) -> Option<(f64, f64)> {
        if col >= GRID_COLS || row >= GRID_ROWS {
            return None;
        }
        let (lat, lon) = radar::cell_latlon(&self.radar.view, GRID_COLS, GRID_ROWS, col, row);
        self.radar_pin = Some((lat, lon));
        let level = self
            .current_frame()
            .map(|f| f.cell_level(col.min(f.cols.saturating_sub(1)), row.min(f.rows.saturating_sub(1))))
            .unwrap_or(0);
        let loc = self.active_location();
        let dist = crate::sources::haversine_km(loc.latitude, loc.longitude, lat, lon);
        self.status = format!(
            "PIN {} · cell {level} {} · {:.0} km from {}",
            crate::tactical::fmt_latlon(lat, lon),
            radar::level_label(level),
            dist,
            loc.name
        );
        Some((lat, lon))
    }

    /// Text copied by the radar "copy raw value" action for a grid cell.
    pub fn radar_pin_readout(&self, col: usize, row: usize) -> String {
        let frame = self.current_frame();
        let (cols, rows) = frame.map(|f| (f.cols, f.rows)).unwrap_or((GRID_COLS, GRID_ROWS));
        let col = col.min(cols.saturating_sub(1));
        let row = row.min(rows.saturating_sub(1));
        let (lat, lon) = radar::cell_latlon(&self.radar.view, cols, rows, col, row);
        let level = frame.map(|f| f.cell_level(col, row)).unwrap_or(0);
        let ftime = frame.map(|f| crate::tactical::fmt_utc(f.time)).unwrap_or_else(|| "n/a".into());
        let src = self.radar.source.map(|s| s.label()).unwrap_or_else(|| "radar not loaded".into());
        let here = self.active_location();
        let dist = crate::sources::haversine_km(here.latitude, here.longitude, lat, lon);
        let dir = bearing_between(here.latitude, here.longitude, lat, lon);
        format!(
            "PIN {} | cell col {col} row {row} | level {level} ({}) | {:.0} km {} of {} | frame {ftime} | source {src}",
            crate::tactical::fmt_latlon(lat, lon),
            radar::level_label(level),
            dist,
            crate::units::compass_word(dir),
            here.name
        )
    }

    fn hour_summary(&self, idx: usize) -> String {
        let Some(d) = &self.data else { return String::new() };
        let u = self.units();
        match d.weather.next_hours(24).get(idx) {
            Some(h) => format!(
                "{} {} {} feels {} · P{}%",
                h.time.format("%H:%M"),
                crate::wmo::glyph(h.code, true),
                u.fmt_temp(h.temp_c),
                u.fmt_temp(h.feels_c),
                h.precip_prob.map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into())
            ),
            None => String::new(),
        }
    }

    fn hour_line(&self, idx: usize) -> String {
        let Some(d) = &self.data else { return String::new() };
        let u = self.units();
        let Some(h) = d.weather.next_hours(24).get(idx) else { return String::new() };
        format!(
            "{} {} | temp {} feels {} | prob {}% | rain {} snow {} | wind {} {} | gust {} | code {}",
            h.time.format("%Y-%m-%d %H:%M"),
            crate::wmo::describe(h.code),
            u.fmt_temp(h.temp_c),
            u.fmt_temp(h.feels_c),
            h.precip_prob.map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into()),
            u.fmt_precip(h.rain_mm),
            u.fmt_snow(h.snow_cm),
            crate::units::compass(h.wind_dir_deg),
            u.fmt_wind(h.wind_kmh),
            h.gust_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into()),
            h.code
        )
    }

    fn hourly_table(&self) -> String {
        let Some(d) = &self.data else { return String::new() };
        let mut out = String::from("HOURLY FORECAST\n");
        for i in 0..d.weather.next_hours(24).len() {
            out.push_str(&self.hour_line(i));
            out.push('\n');
        }
        out
    }

    fn day_line(&self, idx: usize) -> String {
        let Some(d) = &self.data else { return String::new() };
        let u = self.units();
        let Some(day) = d.weather.upcoming_days().get(idx).copied() else { return String::new() };
        format!(
            "{} {} | high {} low {} | prob {}% | rain {} snow {} | wind {} gust {}",
            day.date.format("%Y-%m-%d"),
            crate::wmo::describe(day.code),
            u.fmt_temp(day.tmax_c),
            u.fmt_temp(day.tmin_c),
            day.precip_prob_max.map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into()),
            u.fmt_precip(day.rain_sum_mm),
            u.fmt_snow(day.snow_sum_cm),
            u.fmt_wind(day.wind_max_kmh),
            day.gust_max_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into())
        )
    }

    fn daily_table(&self) -> String {
        let Some(d) = &self.data else { return String::new() };
        let mut out = String::from("DAILY FORECAST\n");
        for i in 0..d.weather.upcoming_days().len() {
            out.push_str(&self.day_line(i));
            out.push('\n');
        }
        out
    }

    fn current_text(&self) -> String {
        let Some(d) = &self.data else { return String::new() };
        let u = self.units();
        let c = &d.weather.current;
        format!(
            "{} {} {} | feels {} | wind {} ({}°) {} gust {} | humidity {}% | pressure {} | precip {} | obs {} | source {}",
            crate::wmo::glyph(c.code, c.is_day),
            u.fmt_temp(c.temp_c),
            crate::wmo::describe(c.code),
            u.fmt_temp(c.feels_c),
            crate::units::compass(c.wind_dir_deg),
            c.wind_dir_deg.round(),
            u.fmt_wind(c.wind_kmh),
            c.gust_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into()),
            c.humidity.map(|h| format!("{h:.0}")).unwrap_or_else(|| "-".into()),
            c.pressure_hpa.map(|p| u.fmt_pressure(p)).unwrap_or_else(|| "-".into()),
            u.fmt_precip(c.precip_mm),
            c.time.format("%Y-%m-%d %H:%M"),
            d.source.label()
        )
    }

    fn briefing_text(&self) -> String {
        let Some(d) = &self.data else { return String::new() };
        let b = &d.briefing;
        let mut s = format!(
            "BRIEFING [{}]\nHEADLINE: {}\nCHANGES: {}\nHISTORY: {}\nNEXT 12H: {}\nCOMMUTE: {}\nRADAR: {}\n",
            b.source.label(),
            b.headline,
            b.changes,
            b.history,
            b.next12h,
            b.commute,
            b.radar_hint
        );
        if b.flags.is_empty() {
            s.push_str("FLAGS: none\n");
        } else {
            s.push_str("FLAGS:\n");
            for f in &b.flags {
                s.push_str(&format!("  [{}] {} — {}\n", f.level.tag(), f.title, f.detail));
            }
        }
        if let Some(n) = &b.note {
            s.push_str(&format!("NOTE: {n}\n"));
        }
        if !b.crosscheck.is_empty() {
            s.push_str("SOURCE CROSS-CHECK:\n");
            for l in &b.crosscheck {
                s.push_str("  ");
                s.push_str(l);
                s.push('\n');
            }
        }
        s
    }

    fn sources_text(&self) -> String {
        let Some(d) = &self.data else { return String::new() };
        let mut s = format!(
            "PRIMARY {} ({})\nCROSS-CHECK [{} {}/100] {}\nPREFERRED {}: {}\n",
            d.source.label(),
            d.source.tag(),
            d.crosscheck.confidence.label(),
            d.crosscheck.score,
            d.crosscheck.summary,
            d.crosscheck.preferred.map(|p| p.tag()).unwrap_or_else(|| "none".into()),
            d.crosscheck.reason
        );
        for src in &d.all_sources {
            s.push_str(&format!("SOURCE {} | {} | {}\n", src.source.tag(), src.source.label(), if src.stale { "cached" } else { "fresh" }));
        }
        for (src, e) in &d.source_errors {
            s.push_str(&format!("UNAVAILABLE {} | {e}\n", src.tag()));
        }
        for l in &d.briefing.crosscheck {
            s.push_str(l);
            s.push('\n');
        }
        if let Some(rs) = self.radar.source {
            s.push_str(&format!("RADAR SOURCE {}\n", rs.label()));
        }
        if let Some(rx) = &self.radar.xcheck {
            s.push_str(&format!("RADAR CROSS-CHECK [{}] {}\n", rx.status.tag(), rx.note));
        }
        s
    }

    fn point_text(&self) -> String {
        let Some(p) = &self.point else { return String::new() };
        let mut s = format!("POINT FORECAST {}\n", p.label);
        if let (Some(src), Some(w), Some(cc)) = (p.source, &p.weather, &p.crosscheck) {
            let c = &w.current;
            s.push_str(&format!(
                "source {} | confidence {} {}/100 | {} {} | feels {} | wind {} {} | P{}% | cross-check: {}\n",
                src.label(),
                cc.confidence.label(),
                cc.score,
                crate::wmo::glyph(c.code, c.is_day),
                format!("{:.1} C", c.temp_c),
                format!("{:.1} C", c.feels_c),
                crate::units::compass(c.wind_dir_deg),
                format!("{:.0} km/h", c.wind_kmh),
                c.precip_mm,
                cc.summary
            ));
        } else if let Some(e) = &p.error {
            s.push_str(&format!("error: {e}\n"));
        }
        s
    }

    fn toggle_alert_expanded(&mut self, idx: usize) {
        if let Some(p) = self.expanded_alerts.iter().position(|x| *x == idx) {
            self.expanded_alerts.remove(p);
        } else {
            self.expanded_alerts.push(idx);
        }
    }

    fn remove_location(&mut self, idx: usize) {
        if self.config.locations.len() <= 1 {
            self.status = "Cannot remove the last saved location".into();
            return;
        }
        if idx >= self.config.locations.len() {
            return;
        }
        let removed = self.config.locations.remove(idx);
        self.actions.push(Action::SaveConfig);
        self.status = format!("Removed {}", removed.name);
        self.picker_index = self.picker_index.min(self.config.locations.len() - 1);
        if idx < self.loc_index {
            self.loc_index -= 1;
        } else if idx == self.loc_index {
            let keep = idx.min(self.config.locations.len() - 1);
            self.loc_index = 0;
            self.set_location(keep);
        }
    }

    fn scroll_active(&mut self, delta: i32) {
        match self.tab {
            Tab::Dashboard => {
                let rows = self.data.as_ref().map(|d| d.weather.next_hours(24).len()).unwrap_or(0);
                let max = rows.saturating_sub(3) as i32;
                self.hourly_scroll = (self.hourly_scroll as i32 + delta).clamp(0, max.max(0)) as usize;
            }
            Tab::Briefing => {
                self.briefing_scroll = (self.briefing_scroll as i32 + delta).clamp(0, 80) as u16;
            }
            Tab::Alerts => {
                self.alerts_scroll = (self.alerts_scroll as i32 + delta).clamp(0, 200) as u16;
            }
            Tab::Help => {
                self.help_scroll = (self.help_scroll as i32 + delta).clamp(0, 40) as u16;
            }
            Tab::Outlook => {
                self.briefing_scroll = (self.briefing_scroll as i32 + delta).clamp(0, 60) as u16;
            }
            Tab::Sources => {
                self.briefing_scroll = (self.briefing_scroll as i32 + delta).clamp(0, 80) as u16;
            }
            Tab::Radar => {}
        }
    }

    /// Open a dropdown for one control, anchored under that control if the
    /// last frame drew it.
    pub fn open_dropdown(&mut self, kind: DropdownKind) {
        let selected = dropdown::current_index(kind, &self.config, self.loc_index, &self.radar.view);
        let (x, y) = self
            .hits
            .rect_of(&HitTarget::Dropdown(kind))
            .map(|r| (r.x, r.y + r.height.saturating_sub(1)))
            .unwrap_or((6, 8));
        self.menu = None;
        self.dropdown = Some(Dropdown { kind, selected, x, y });
    }

    fn key_dropdown(&mut self, key: KeyEvent) {
        let Some(dd) = self.dropdown.as_ref() else { return };
        let kind = dd.kind;
        let len = dropdown::items(kind, &self.config, self.loc_index, &self.radar.view).len();
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Tab => self.dropdown = None,
            KeyCode::Char('q') => {
                self.dropdown = None;
                self.quit = true;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(d) = self.dropdown.as_mut() { d.selected = d.selected.saturating_sub(1); }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(d) = self.dropdown.as_mut() { d.selected = (d.selected + 1).min(last); }
            }
            KeyCode::Home => {
                if let Some(d) = self.dropdown.as_mut() { d.selected = 0; }
            }
            KeyCode::End => {
                if let Some(d) = self.dropdown.as_mut() { d.selected = last; }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                let sel = self.dropdown.as_ref().map(|d| d.selected).unwrap_or(0);
                self.apply_dropdown(kind, sel);
            }
            KeyCode::Char(c) if DropdownKind::for_key(c) == Some(kind) => self.dropdown = None,
            KeyCode::Char(c) if DropdownKind::for_key(c).is_some() => {
                if let Some(next) = DropdownKind::for_key(c) { self.open_dropdown(next); }
            }
            _ => {}
        }
    }

    /// Apply the entry at `index` of a dropdown and close it.
    pub fn apply_dropdown(&mut self, kind: DropdownKind, index: usize) {
        self.dropdown = None;
        let n = dropdown::items(kind, &self.config, self.loc_index, &self.radar.view).len();
        if index >= n {
            return;
        }
        match kind {
            DropdownKind::Station => {
                let saved = self.config.locations.len();
                if index < saved {
                    self.set_location(index);
                    let label = self.active_location().label();
                    self.status = format!("Location: {label}");
                } else if index == saved {
                    self.start_add_location();
                } else {
                    self.status = "Detecting location…".into();
                    self.actions.push(Action::DetectLocation);
                }
            }
            DropdownKind::Units => {
                self.config.units = dropdown::unit_at(index);
                let u = self.units();
                self.status = format!("Units: {} / {}", u.temp_unit(), u.wind_unit());
                self.actions.push(Action::SaveConfig);
            }
            DropdownKind::Theme => {
                self.config.theme = dropdown::theme_at(index);
                self.status = format!("Theme: {:?}", self.config.theme);
                self.actions.push(Action::SaveConfig);
            }
            DropdownKind::Map => {
                self.config.map = dropdown::map_at(index);
                self.status = format!("Map underlay: {}", self.config.map.label());
                self.actions.push(Action::SaveConfig);
            }
            DropdownKind::Product => {
                self.config.radar_product = dropdown::product_at(index);
                self.status = format!("Radar layer: {}", self.config.radar_product.label());
                self.actions.push(Action::SaveConfig);
                self.invalidate_radar();
            }
            DropdownKind::Range => {
                let z = dropdown::range_zoom_at(index);
                self.config.radar_zoom = z;
                self.radar.view.zoom = z;
                self.status = format!("Radar range: {}", self.radar.view.span_label(GRID_COLS));
                self.actions.push(Action::SaveConfig);
                self.invalidate_radar();
            }
            DropdownKind::Speed => {
                self.config.anim_speed = dropdown::speed_at(index);
                self.status = format!("Animation speed: {}", self.config.anim_speed.label());
                self.actions.push(Action::SaveConfig);
            }
            DropdownKind::Interval => {
                let secs = dropdown::refresh_at(index);
                self.config.refresh_secs = secs;
                self.refresh_due_s = crate::api::now_unix() + secs as i64;
                self.status = format!("Auto refresh: every {}", dropdown::refresh_label(secs));
                self.actions.push(Action::SaveConfig);
            }
        }
    }

    fn start_add_location(&mut self) {
        self.mode = InputMode::AddLocation;
        self.add_query.clear();
        self.add_busy = false;
        self.status = "Type a place name and press Enter (Esc cancels)".into();
    }

    fn key_menu(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.menu = None,
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(m) = self.menu.as_mut() {
                    m.selected = m.selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(m) = self.menu.as_mut() {
                    if !m.items.is_empty() {
                        m.selected = (m.selected + 1).min(m.items.len() - 1);
                    }
                }
            }
            KeyCode::Enter => {
                if let Some(item) = self.menu.as_ref().and_then(|m| m.items.get(m.selected)).map(|i| i.action.clone()) {
                    self.run_menu_action(item);
                }
            }
            _ => {}
        }
    }

    fn key_rename(&mut self, key: KeyEvent, idx: usize) {
        match key.code {
            KeyCode::Esc => {
                self.mode = InputMode::Normal;
                self.status.clear();
            }
            KeyCode::Backspace => {
                self.add_query.pop();
            }
            KeyCode::Enter => {
                let q = self.add_query.trim().to_string();
                if q.is_empty() {
                    self.status = "Name cannot be empty".into();
                    return;
                }
                if let Some(loc) = self.config.locations.get_mut(idx) {
                    loc.name = q.clone();
                }
                self.mode = InputMode::Normal;
                self.actions.push(Action::SaveConfig);
                self.status = format!("Renamed location to {q}");
            }
            KeyCode::Char(c) => {
                if self.add_query.chars().count() < 32 && (c.is_alphanumeric() || " -.'".contains(c)) {
                    self.add_query.push(c);
                }
            }
            _ => {}
        }
    }

    pub fn apply_point_forecast(&mut self, lat: f64, lon: f64, result: Result<ChainResult, String>) {
        let Some(p) = self.point.as_mut() else { return };
        if (p.lat - lat).abs() > 1e-6 || (p.lon - lon).abs() > 1e-6 {
            return;
        }
        p.loading = false;
        match result {
            Ok(chain) if !chain.sources.is_empty() => {
                let now_ref = crosscheck::reference_time(&chain.sources);
                let cc = crosscheck::build_crosscheck(&chain.sources, None, now_ref);
                let primary = cc
                    .preferred
                    .and_then(|pr| chain.sources.iter().find(|s| s.source.id == pr.id))
                    .unwrap_or(&chain.sources[0]);
                p.source = Some(primary.source);
                p.weather = Some(primary.data.clone());
                p.crosscheck = Some(cc);
                p.source_errors = chain.errors.clone();
                p.error = None;
            }
            Ok(chain) => {
                p.error = Some(chain.errors.iter().map(|(s, e)| format!("{}: {e}", s.short)).collect::<Vec<_>>().join(" | "));
            }
            Err(e) => p.error = Some(e),
        }
    }

    fn build_menu(&self, target: &HitTarget) -> (String, Vec<MenuItem>) {
        let mut items: Vec<MenuItem> = Vec::new();
        let mut push = |label: &str, action: MenuAction| items.push(MenuItem { label: label.to_string(), action });
        let radar_point_menu = |items: &mut Vec<MenuItem>, c: usize, r: usize, lat: f64, lon: f64, readonly: String| {
            let mut p = |label: &str, action: MenuAction| items.push(MenuItem { label: label.to_string(), action });
            p("Set as radar origin", MenuAction::SetOrigin { lat, lon });
            p("Forecast at this point", MenuAction::ForecastAt { lat, lon });
            p("Copy raw cell value", MenuAction::Copy(readonly));
            p("Copy coordinates", MenuAction::Copy(crate::tactical::fmt_latlon(lat, lon)));
            p("Recenter on location", MenuAction::Recenter);
            p("Zoom in", MenuAction::ZoomIn);
            p("Zoom out", MenuAction::ZoomOut);
            let _ = (c, r);
        };
        match target {
            HitTarget::Tab(t) => {
                push(&format!("Open {}", t.title()), MenuAction::Tab(*t));
                push("Refresh data", MenuAction::Refresh);
            }
            HitTarget::RadarCell { col, row } => {
                let fm = self.current_frame();
                let (cols, rows) = fm.map(|f| (f.cols, f.rows)).unwrap_or((GRID_COLS, GRID_ROWS));
                let c = (*col).min(cols.saturating_sub(1));
                let r = (*row).min(rows.saturating_sub(1));
                let (lat, lon) = radar::cell_latlon(&self.radar.view, cols, rows, c, r);
                let readout = self.radar_pin_readout(c, r);
                let mut its = Vec::new();
                radar_point_menu(&mut its, c, r, lat, lon, readout);
                return (format!("RADAR POINT {}", crate::tactical::fmt_latlon(lat, lon)), its);
            }
            HitTarget::Panel(PanelKind::RadarScope) => {
                let lat = self.radar.view.center_lat;
                let lon = self.radar.view.center_lon;
                let readout = self.radar_pin_readout(GRID_COLS / 2, GRID_ROWS / 2);
                let mut its = Vec::new();
                radar_point_menu(&mut its, GRID_COLS / 2, GRID_ROWS / 2, lat, lon, readout);
                return ("RADAR SCOPE".into(), its);
            }
            HitTarget::Panel(PanelKind::RadarInfo) => {
                push("Copy radar summary", MenuAction::Copy(self.radar_summary_text()));
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Toggle loop", MenuAction::ToggleLoop);
                push("Toggle sweep", MenuAction::ToggleSweep);
                push("Recenter on location", MenuAction::Recenter);
                push("Zoom in", MenuAction::ZoomIn);
                push("Zoom out", MenuAction::ZoomOut);
                push("Radar layer…", MenuAction::OpenDropdown(DropdownKind::Product));
                push("Radar range…", MenuAction::OpenDropdown(DropdownKind::Range));
                push("Map style…", MenuAction::OpenDropdown(DropdownKind::Map));
                push("Animation speed…", MenuAction::OpenDropdown(DropdownKind::Speed));
                return ("RADAR INFO".into(), items);
            }
            HitTarget::Hour(i) => {
                push(&format!("Select hour {}", i), MenuAction::SelectHour(*i));
                push("Copy hour line", MenuAction::Copy(self.hour_line(*i)));
                push("Copy hourly table", MenuAction::Copy(self.hourly_table()));
                push("Scroll forecast up", MenuAction::Scroll(-1));
                push("Scroll forecast down", MenuAction::Scroll(1));
                return (format!("HOURLY ROW {}", i), items);
            }
            HitTarget::Panel(PanelKind::Hourly) => {
                push("Copy hourly table", MenuAction::Copy(self.hourly_table()));
                push("Copy full view", MenuAction::CopyView);
                push("Export view…", MenuAction::OpenExport);
                push("Scroll forecast up", MenuAction::Scroll(-1));
                push("Scroll forecast down", MenuAction::Scroll(1));
                push("Refresh data", MenuAction::Refresh);
                return ("HOURLY FORECAST".into(), items);
            }
            HitTarget::Day(i) => {
                push(&format!("Select day {}", i), MenuAction::SelectDay(*i));
                push("Copy day line", MenuAction::Copy(self.day_line(*i)));
                push("Copy daily forecast", MenuAction::Copy(self.daily_table()));
                return (format!("DAILY ROW {}", i), items);
            }
            HitTarget::Panel(PanelKind::Daily) => {
                push("Copy daily forecast", MenuAction::Copy(self.daily_table()));
                push("Copy full view", MenuAction::CopyView);
                push("Export view…", MenuAction::OpenExport);
                push("Refresh data", MenuAction::Refresh);
                return ("DAILY FORECAST".into(), items);
            }
            HitTarget::AlertRow(i) => {
                push("Expand / collapse alert", MenuAction::ToggleAlert(*i));
                push("Open in alerts tab", MenuAction::OpenAlert(*i));
                push("Copy alert", MenuAction::CopyAlert(*i));
                push("Copy all alerts", MenuAction::CopyAllAlerts);
                return (format!("ALERT {}", i + 1), items);
            }
            HitTarget::Panel(PanelKind::AlertsStrip) | HitTarget::Panel(PanelKind::AlertDetail) => {
                if let Some(d) = &self.data {
                    if self.data.as_ref().map(|x| !x.alerts.is_empty()).unwrap_or(false) {
                        let first = self.selected_alert.unwrap_or(0).min(d.alerts.len() - 1);
                        push("Open in alerts tab", MenuAction::OpenAlert(first));
                        push("Copy all alerts", MenuAction::CopyAllAlerts);
                    }
                }
                push("Refresh data", MenuAction::Refresh);
                return ("ALERTS".into(), items);
            }
            HitTarget::Panel(PanelKind::AlertsList) => {
                push("Expand all alerts", MenuAction::ExpandAllAlerts(true));
                push("Collapse all alerts", MenuAction::ExpandAllAlerts(false));
                push("Copy all alerts", MenuAction::CopyAllAlerts);
                push("Refresh data", MenuAction::Refresh);
                return ("ALERTS LIST".into(), items);
            }
            HitTarget::Panel(PanelKind::Current) => {
                push("Copy current conditions", MenuAction::Copy(self.current_text()));
                push("Refresh data", MenuAction::Refresh);
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Copy full view", MenuAction::CopyView);
                push("Export view…", MenuAction::OpenExport);
                push("My watch rules…", MenuAction::OpenWatch);
                push("Refresh radar", MenuAction::RefreshRadar);
                return ("CURRENT CONDITIONS".into(), items);
            }
            HitTarget::Panel(PanelKind::Briefing) | HitTarget::Panel(PanelKind::Intel) => {
                push("Copy briefing", MenuAction::Copy(self.briefing_text()));
                push("Copy source chain + cross-check", MenuAction::Copy(self.sources_text()));
                push("Export view…", MenuAction::OpenExport);
                push("Refresh data", MenuAction::Refresh);
                return ("BRIEFING".into(), items);
            }
            HitTarget::Panel(PanelKind::Outlook) => {
                push("Copy full view", MenuAction::CopyView);
                push("Export view…", MenuAction::OpenExport);
                push("My watch rules…", MenuAction::OpenWatch);
                push("Refresh data", MenuAction::Refresh);
                return ("OUTLOOK".into(), items);
            }
            HitTarget::Panel(PanelKind::RadarTimeline) => {
                push("Play / pause loop", MenuAction::ToggleLoop);
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Radar range…", MenuAction::OpenDropdown(DropdownKind::Range));
                push("Animation speed…", MenuAction::OpenDropdown(DropdownKind::Speed));
                return ("RADAR TIMELINE".into(), items);
            }
            HitTarget::Panel(PanelKind::Watch) => {
                push("My watch rules…", MenuAction::OpenWatch);
                push("Refresh data", MenuAction::Refresh);
                return ("MY WATCH".into(), items);
            }
            HitTarget::Panel(PanelKind::CrossCheck) | HitTarget::Panel(PanelKind::Sources) => {
                push("Copy source chain + cross-check", MenuAction::Copy(self.sources_text()));
                push("Copy full view", MenuAction::CopyView);
                push("Export view…", MenuAction::OpenExport);
                push("Refresh data", MenuAction::Refresh);
                push("Refresh radar", MenuAction::RefreshRadar);
                return ("SOURCES / CROSS-CHECK".into(), items);
            }
            HitTarget::Panel(PanelKind::Banner) => {
                if self.data.as_ref().map(|d| !d.alerts.is_empty()).unwrap_or(false) {
                    push("Open alert", MenuAction::OpenAlert(0));
                    push("Copy alert", MenuAction::CopyAlert(0));
                    push("Copy all alerts", MenuAction::CopyAllAlerts);
                } else {
                    push("Open alerts tab", MenuAction::Tab(Tab::Alerts));
                    push("Edit my watch rules…", MenuAction::OpenWatch);
                }
                push("Export view…", MenuAction::OpenExport);
                push("Refresh data", MenuAction::Refresh);
                return ("ALERT BANNER".into(), items);
            }
            HitTarget::Panel(PanelKind::Header) => {
                push("Refresh data", MenuAction::Refresh);
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Locations…", MenuAction::OpenLocations);
                push("Switch theme (amber/green)", MenuAction::ToggleTheme);
                push("Toggle radar sweep", MenuAction::ToggleSweep);
                push("Toggle radar loop", MenuAction::ToggleLoop);
                push("Help", MenuAction::Tab(Tab::Help));
                push("Pick location…", MenuAction::OpenDropdown(DropdownKind::Station));
                push("Units…", MenuAction::OpenDropdown(DropdownKind::Units));
                push("Theme…", MenuAction::OpenDropdown(DropdownKind::Theme));
                push("Map style…", MenuAction::OpenDropdown(DropdownKind::Map));
                push("Refresh interval…", MenuAction::OpenDropdown(DropdownKind::Interval));
                push("My watch rules…", MenuAction::OpenWatch);
                push("Export view…", MenuAction::OpenExport);
                return ("CONSOLE".into(), items);
            }
            HitTarget::LocationRow(i) => {
                push("Switch to location", MenuAction::SwitchLocation(*i));
                push("Rename location…", MenuAction::RenameLocation(*i));
                push("Remove location", MenuAction::RemoveLocation(*i));
                push("Add location…", MenuAction::AddLocation);
                push("Detect location (auto)", MenuAction::DetectLocation);
                return (format!("LOCATION {}", i + 1), items);
            }
            HitTarget::Panel(PanelKind::Locations) => {
                let i = self.loc_index;
                push("Open location list", MenuAction::OpenLocations);
                push("Rename current location…", MenuAction::RenameLocation(i));
                push("Remove current location", MenuAction::RemoveLocation(i));
                push("Add location…", MenuAction::AddLocation);
                push("Detect location (auto)", MenuAction::DetectLocation);
                push("Units…", MenuAction::OpenDropdown(DropdownKind::Units));
                push("Theme…", MenuAction::OpenDropdown(DropdownKind::Theme));
                return ("LOCATIONS".into(), items);
            }
            HitTarget::Panel(PanelKind::Status) => {
                push("Refresh data", MenuAction::Refresh);
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Copy status line", MenuAction::Copy(self.status.clone()));
                push("My watch rules…", MenuAction::OpenWatch);
                push("Export view…", MenuAction::OpenExport);
                push("Detect location (auto)", MenuAction::DetectLocation);
                push("Help", MenuAction::Tab(Tab::Help));
                return ("STATUS".into(), items);
            }
            HitTarget::Panel(PanelKind::Help) => {
                push("Open dashboard", MenuAction::Tab(Tab::Dashboard));
                push("Locations…", MenuAction::OpenLocations);
                push("Detect location (auto)", MenuAction::DetectLocation);
                push("Switch theme (amber/green)", MenuAction::ToggleTheme);
                return ("HELP".into(), items);
            }
            HitTarget::PointPopup | HitTarget::Panel(PanelKind::PointPopup) => {
                push("Copy point forecast", MenuAction::Copy(self.point_text()));
                push("Close popup", MenuAction::ClosePopup);
                return ("POINT FORECAST".into(), items);
            }
            HitTarget::MenuItem(_)
            | HitTarget::Panel(PanelKind::General)
            | HitTarget::WatchRow(_)
            | HitTarget::RadarFrame(_)
            | HitTarget::Dropdown(_)
            | HitTarget::DropdownItem(_, _) => {
                push("Refresh data", MenuAction::Refresh);
                push("Refresh radar", MenuAction::RefreshRadar);
                push("Locations…", MenuAction::OpenLocations);
                push("My watch rules…", MenuAction::OpenWatch);
                push("Export view…", MenuAction::OpenExport);
                push("Refresh interval…", MenuAction::OpenDropdown(DropdownKind::Interval));
                push("Detect location (auto)", MenuAction::DetectLocation);
                push("Switch theme (amber/green)", MenuAction::ToggleTheme);
                push("Help", MenuAction::Tab(Tab::Help));
                return ("CONSOLE".into(), items);
            }
        }
        let title = "MENU".to_string();
        (title, items)
    }

    fn radar_summary_text(&self) -> String {
        let src = self.radar.source.map(|s| s.label()).unwrap_or_else(|| "radar not loaded".into());
        let mut s = format!("RADAR {} | view centre {} | {}\n", src, crate::tactical::fmt_latlon(self.radar.view.center_lat, self.radar.view.center_lon), self.radar.view.span_label(GRID_COLS));
        if let Some(an) = &self.radar.analysis {
            s.push_str(&format!(
                "coverage {:.1}% | peak {} | at location {} | nearest {} | track {:?} | ETA {} min | frame {}\n",
                an.coverage_pct,
                radar::level_label(an.max_level),
                radar::level_label(an.at_location_level),
                an.nearest_km.map(|k| format!("{k:.0} km")).unwrap_or_else(|| "none".into()),
                an.track,
                an.precip_eta_min.map(|m| format!("{m:.0}")).unwrap_or_else(|| "-".into()),
                crate::tactical::fmt_utc(an.frame_time)
            ));
        }
        if let Some(x) = &self.radar.xcheck {
            s.push_str(&format!("coverage cross-check [{}] {}\n", x.status.tag(), x.note));
        }
        if let Some((lat, lon)) = self.radar_pin {
            s.push_str(&format!("pin {} | {}\n", crate::tactical::fmt_latlon(lat, lon), self.radar_pin_readout_at(lat, lon)));
        }
        s
    }

    fn radar_pin_readout_at(&self, lat: f64, lon: f64) -> String {
        match radar::location_cell(&self.radar.view, GRID_COLS, GRID_ROWS, lat, lon) {
            Some((c, r)) => self.radar_pin_readout(c, r),
            None => format!("{} is outside the current radar view", crate::tactical::fmt_latlon(lat, lon)),
        }
    }

    fn open_menu(&mut self, x: u16, y: u16, target: HitTarget) {
        self.dropdown = None;
        let (title, items) = self.build_menu(&target);
        if items.is_empty() {
            return;
        }
        self.menu = Some(ContextMenu { x, y, title, items, selected: 0 });
    }

    fn run_menu_action(&mut self, action: MenuAction) {
        self.menu = None;
        match action {
            MenuAction::None | MenuAction::CloseMenu => {}
            MenuAction::DetectLocation => {
                self.mode = InputMode::Normal;
                self.status = "Detecting location…".into();
                self.actions.push(Action::DetectLocation);
            }
            MenuAction::Copy(text) => {
                self.status = format!("Copied {} chars (OSC 52)", text.chars().count());
                self.actions.push(Action::CopyText(text));
            }
            MenuAction::SetOrigin { lat, lon } => {
                self.radar.view.recenter(lat, lon);
                self.radar_pin = Some((lat, lon));
                self.status = format!("Origin set {}", crate::tactical::fmt_latlon(lat, lon));
                self.invalidate_radar();
            }
            MenuAction::ForecastAt { lat, lon } => {
                let here = self.active_location().clone();
                let loc = SavedLocation {
                    name: format!("PIN {}", crate::tactical::fmt_latlon(lat, lon)),
                    region: String::new(),
                    country: String::new(),
                    country_code: crate::sources::guess_country(lat, lon).to_string(),
                    latitude: lat,
                    longitude: lon,
                    timezone: here.timezone.clone(),
                    home: false,
                };
                self.point = Some(PointForecast {
                    lat,
                    lon,
                    label: crate::tactical::fmt_latlon(lat, lon),
                    loading: true,
                    source: None,
                    weather: None,
                    crosscheck: None,
                    error: None,
                    source_errors: Vec::new(),
                });
                self.actions.push(Action::PointForecast { lat, lon, loc });
            }
            MenuAction::ZoomIn => {
                self.radar.view.zoom_in();
                self.invalidate_radar();
            }
            MenuAction::ZoomOut => {
                self.radar.view.zoom_out();
                self.invalidate_radar();
            }
            MenuAction::Recenter => {
                let loc = self.active_location().clone();
                self.radar.view.recenter(loc.latitude, loc.longitude);
                self.invalidate_radar();
            }
            MenuAction::Refresh => {
                self.actions.push(Action::FetchData);
                self.actions.push(Action::RefreshRadar);
                self.status = "Refreshing…".into();
            }
            MenuAction::RefreshRadar => {
                self.actions.push(Action::RefreshRadar);
                self.status = "Refreshing radar…".into();
            }
            MenuAction::ToggleLoop => {
                self.radar.playing = !self.radar.playing;
                self.anim_accum_ms = 0;
            }
            MenuAction::ToggleSweep => {
                self.config.sweep = !self.config.sweep;
                self.status = format!("Sweep {}", if self.config.sweep { "ON" } else { "OFF" });
            }
            MenuAction::ToggleTheme => self.toggle_theme(),
            MenuAction::SwitchLocation(i) => {
                self.mode = InputMode::Normal;
                self.status.clear();
                self.set_tab(Tab::Dashboard);
                self.set_location(i);
            }
            MenuAction::RenameLocation(i) => {
                self.mode = InputMode::RenameLocation(i);
                self.add_query = self.config.locations.get(i).map(|l| l.name.clone()).unwrap_or_default();
                self.add_busy = false;
                self.status = "Rename location: type a new name, Enter saves, Esc cancels".into();
            }
            MenuAction::RemoveLocation(i) => self.remove_location(i),
            MenuAction::AddLocation => self.start_add_location(),
            MenuAction::OpenDropdown(kind) => self.open_dropdown(kind),
            MenuAction::OpenExport => self.open_export_menu(),
            MenuAction::ExportFile { html } => self.open_export_folder(html),
            MenuAction::CopyView => {
                let text = self.export_text();
                self.status = format!("Copied full view ({} chars, OSC 52)", text.chars().count());
                self.actions.push(Action::CopyText(text));
            }
            MenuAction::OpenWatch => {
                self.mode = InputMode::Normal;
                self.watch_open = true;
                self.watch_sel = self.watch_sel.min(self.config.watch.len().saturating_sub(1));
            }
            MenuAction::OpenLocations => {
                self.mode = InputMode::LocationPicker;
                self.picker_index = self.loc_index;
                self.status = "Select a location: Enter use · a add · x remove · Esc cancel".into();
            }
            MenuAction::OpenAlert(i) => {
                self.selected_alert = Some(i);
                if !self.expanded_alerts.contains(&i) {
                    self.expanded_alerts.push(i);
                }
                self.set_tab(Tab::Alerts);
                self.alerts_scroll = 0;
            }
            MenuAction::ToggleAlert(i) => {
                self.toggle_alert_expanded(i);
                self.selected_alert = Some(i);
            }
            MenuAction::ExpandAllAlerts(b) => {
                self.expanded_alerts.clear();
                if b {
                    let n = self.data.as_ref().map(|d| d.alerts.len()).unwrap_or(0);
                    self.expanded_alerts.extend(0..n);
                }
            }
            MenuAction::CopyAlert(i) => {
                if let Some(a) = self.data.as_ref().and_then(|d| d.alerts.get(i)) {
                    self.status = "Copied alert (OSC 52)".into();
                    self.actions.push(Action::CopyText(format_alert(a)));
                }
            }
            MenuAction::CopyAllAlerts => {
                if let Some(d) = self.data.as_ref() {
                    let text = d.alerts.iter().map(format_alert).collect::<Vec<_>>().join("\n");
                    self.status = "Copied alerts (OSC 52)".into();
                    self.actions.push(Action::CopyText(text));
                }
            }
            MenuAction::SelectHour(i) => {
                self.selected_hour = i;
                self.status = format!("Hour selected: {}", self.hour_summary(i));
            }
            MenuAction::SelectDay(i) => self.selected_day = i,
            MenuAction::Scroll(d) => self.scroll_active(d),
            MenuAction::Tab(t) => self.set_tab(t),
            MenuAction::ClosePopup => self.point = None,
        }
    }

    fn click_target(&mut self, x: u16, y: u16) {
        let Some(target) = self.hits.hit(x, y) else { return };
        match target {
            HitTarget::Tab(t) => self.set_tab(t),
            HitTarget::RadarCell { col, row } => {
                self.pin_at_cell(col, row);
                self.drag = Some(DragState { last_col: x, last_row: y, moved: false, radar: true });
            }
            HitTarget::Panel(PanelKind::RadarScope) => {
                self.drag = Some(DragState { last_col: x, last_row: y, moved: false, radar: true });
            }
            HitTarget::Hour(i) => {
                self.selected_hour = i;
                self.status = format!("Hour selected: {}", self.hour_summary(i));
            }
            HitTarget::Day(i) => {
                self.selected_day = i;
                self.status = format!("Day selected: {}", self.day_line(i).chars().take(80).collect::<String>());
            }
            HitTarget::AlertRow(i) => {
                self.toggle_alert_expanded(i);
                self.selected_alert = Some(i);
            }
            HitTarget::LocationRow(i) => {
                self.mode = InputMode::Normal;
                self.status.clear();
                self.set_tab(Tab::Dashboard);
                self.set_location(i);
            }
            HitTarget::Panel(PanelKind::Banner) => {
                if self.data.as_ref().map(|d| !d.alerts.is_empty()).unwrap_or(false) {
                    self.set_tab(Tab::Alerts);
                } else if !self.triggers.is_empty() {
                    self.watch_open = true;
                }
            }
            HitTarget::RadarFrame(i) => {
                if !self.radar.frames.is_empty() {
                    self.radar.playing = false;
                    self.radar.index = i.min(self.radar.frames.len() - 1);
                    let fr = &self.radar.frames[self.radar.index];
                    self.status = format!(
                        "Radar frame {}/{} · {}{}",
                        self.radar.index + 1,
                        self.radar.frames.len(),
                        crate::tactical::fmt_utc(fr.time),
                        if fr.is_forecast { " · forecast" } else { "" }
                    );
                }
            }
            HitTarget::WatchRow(i) => {
                if let Some(r) = self.config.watch.get_mut(i) {
                    r.enabled = !r.enabled;
                }
                self.watch_sel = i;
                self.watch_changed();
            }
            HitTarget::Panel(PanelKind::Locations) => {
                self.mode = InputMode::LocationPicker;
                self.picker_index = self.loc_index;
            }
            HitTarget::Dropdown(kind) => self.open_dropdown(kind),
            _ => {}
        }
    }

    fn mouse_zoom(&mut self, zoom_in: bool) {
        if zoom_in {
            self.radar.view.zoom_in();
        } else {
            self.radar.view.zoom_out();
        }
        self.invalidate_radar();
    }

    /// Mouse handling: SGR events arrive already parsed by crossterm.
    pub fn handle_mouse(&mut self, m: MouseEvent) {
        use ratatui::crossterm::event::{MouseButton, MouseEventKind};
        let (x, y) = (m.column, m.row);
        match m.kind {
            MouseEventKind::Moved => {
                self.hover = self.hits.hit(x, y);
                if let Some(menu) = self.menu.as_mut() {
                    if let Some(HitTarget::MenuItem(i)) = self.hover {
                        menu.selected = i.min(menu.items.len().saturating_sub(1));
                    }
                }
                if let Some(HitTarget::DropdownItem(kind, i)) = self.hover.clone() {
                    if let Some(dd) = self.dropdown.as_mut() {
                        if dd.kind == kind {
                            dd.selected = i;
                        }
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if self.watch_open {
                    if let Some(HitTarget::WatchRow(i)) = self.hits.hit(x, y) {
                        if let Some(r) = self.config.watch.get_mut(i) {
                            r.enabled = !r.enabled;
                        }
                        self.watch_sel = i;
                        self.watch_changed();
                    } else {
                        self.watch_open = false;
                    }
                    return;
                }
                if self.menu.is_some() {
                    if let Some(HitTarget::MenuItem(i)) = self.hits.hit(x, y) {
                        if let Some(item) = self.menu.as_ref().and_then(|m| m.items.get(i)).map(|it| it.action.clone()) {
                            self.run_menu_action(item);
                        }
                    } else {
                        self.menu = None;
                    }
                    return;
                }
                if self.dropdown.is_some() {
                    match self.hits.hit(x, y) {
                        Some(HitTarget::DropdownItem(kind, i)) => self.apply_dropdown(kind, i),
                        Some(HitTarget::Dropdown(kind))
                            if self.dropdown.as_ref().is_some_and(|d| d.kind == kind) =>
                        {
                            self.dropdown = None;
                        }
                        _ => self.dropdown = None,
                    }
                    return;
                }
                if self.point.is_some() {
                    if self.hits.hit(x, y) != Some(HitTarget::PointPopup) {
                        self.point = None;
                    }
                    return;
                }
                if self.mode != InputMode::Normal {
                    if matches!(self.mode, InputMode::LocationPicker) {
                        if let Some(HitTarget::LocationRow(i)) = self.hits.hit(x, y) {
                            self.mode = InputMode::Normal;
                            self.status.clear();
                            self.set_tab(Tab::Dashboard);
                            self.set_location(i);
                        }
                    }
                    return;
                }
                self.click_target(x, y);
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if self.watch_open {
                    self.watch_open = false;
                    return;
                }
                if self.dropdown.is_some() {
                    self.dropdown = None;
                }
                if self.point.is_some() {
                    self.point = None;
                    return;
                }
                if let Some(HitTarget::Dropdown(kind)) = self.hits.hit(x, y) {
                    self.open_dropdown(kind);
                    return;
                }
                if let Some(target) = self.hits.hit(x, y) {
                    self.open_menu(x, y, target);
                }
            }
            MouseEventKind::Down(MouseButton::Middle) => {
                if matches!(self.hits.hit(x, y), Some(HitTarget::RadarCell { .. }) | Some(HitTarget::Panel(PanelKind::RadarScope))) {
                    let loc = self.active_location().clone();
                    self.radar.view.recenter(loc.latitude, loc.longitude);
                    self.invalidate_radar();
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.mode != InputMode::Normal
                    || self.menu.is_some()
                    || self.point.is_some()
                    || self.dropdown.is_some()
                {
                    return;
                }
                let Some(drag) = self.drag.as_mut() else { return };
                if !drag.radar {
                    return;
                }
                let dx = x as i32 - drag.last_col as i32;
                let dy = y as i32 - drag.last_row as i32;
                if dx != 0 || dy != 0 {
                    drag.last_col = x;
                    drag.last_row = y;
                    drag.moved = true;
                    // Dragging the map right moves the view centre west; dragging down moves it north.
                    self.radar.view.pan(-dx, dy);
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(drag) = self.drag.take() {
                    if drag.radar && drag.moved {
                        self.invalidate_radar();
                        self.status = format!(
                            "Radar panned to {} ({})",
                            crate::tactical::fmt_latlon(self.radar.view.center_lat, self.radar.view.center_lon),
                            self.radar.view.span_label(GRID_COLS)
                        );
                    }
                }
            }
            MouseEventKind::ScrollUp => {
                if matches!(self.hits.hit(x, y), Some(HitTarget::RadarCell { .. }) | Some(HitTarget::Panel(PanelKind::RadarScope))) {
                    self.mouse_zoom(true);
                } else if self.menu.is_none() && self.mode == InputMode::Normal {
                    self.scroll_active(-2);
                }
            }
            MouseEventKind::ScrollDown => {
                if matches!(self.hits.hit(x, y), Some(HitTarget::RadarCell { .. }) | Some(HitTarget::Panel(PanelKind::RadarScope))) {
                    self.mouse_zoom(false);
                } else if self.menu.is_none() && self.mode == InputMode::Normal {
                    self.scroll_active(2);
                }
            }
            MouseEventKind::ScrollLeft => {
                self.scroll_active(-2);
            }
            MouseEventKind::ScrollRight => {
                self.scroll_active(2);
            }
            _ => {}
        }
    }
}

fn bearing_between(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let p1 = lat1.to_radians();
    let p2 = lat2.to_radians();
    let dl = (lon2 - lon1).to_radians();
    let east = dl.sin() * p2.cos();
    let north = p1.cos() * p2.sin() - p1.sin() * p2.cos() * dl.cos();
    radar::bearing_deg(east, north)
}

/// File-name safe version of a place name.
fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "place".into()
    } else {
        trimmed
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn format_alert(a: &crate::api::alerts::Alert) -> String {
    let mut s = format!(
        "[{} · {}] {}\nAreas: {}\nExpires: {}  Ends: {}\nHeadline: {}\n",
        a.source, a.severity, a.event, a.areas, a.expires, a.ends, a.headline
    );
    if !a.description.is_empty() {
        s.push_str(&format!("Description: {}\n", a.description));
    }
    if !a.instruction.is_empty() {
        s.push_str(&format!("Instruction: {}\n", a.instruction));
    }
    s
}

/// Grid size used for radar sampling (the UI crops it to the terminal area).
pub fn radar_grid() -> (usize, usize) {
    (GRID_COLS, GRID_ROWS)
}
