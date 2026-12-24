use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ratatui::crossterm::event::{Event, KeyEventKind};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use weather_tui::ai::tools::ToolContext;
use weather_tui::ai::{Briefing, Intelligence};
use weather_tui::api::rainviewer::{RadarFrameRef, RadarIndex, Tile};
use weather_tui::api::{alerts, now_unix, open_meteo, rainviewer};
use weather_tui::app::{Action, App, AppEvent, LocationData, RadarReady, RadarRequest};
use weather_tui::cache::{cached_fetch, Cache};
use weather_tui::config::{AiBackendSetting, Config, SavedLocation};
use weather_tui::locate;
use weather_tui::crosscheck;
use weather_tui::radar::{self, GRID_COLS, GRID_ROWS};
use weather_tui::sources::{self, radar_eccc, SourceId};
use weather_tui::ui;

const ALERTS_TTL: i64 = 300;
const RADAR_INDEX_TTL: i64 = 300;
const MAX_TILE_CACHE: usize = 400;

const USAGE: &str = "\
weather-tui - terminal weather app with live radar and built-in intelligence

USAGE:
    weather-tui [OPTIONS] [PLACE]

ARGS:
    PLACE            Geocode this place, save it to the config and open it

OPTIONS:
    --print          Print a text report (current, hourly, daily, briefing, alerts, radar) and exit
    --locate         Re-detect the machine location (IP lookup, timezone fallback) and save it as home
    --config <PATH>  Use this config file instead of the default
    --no-ai          Force the rule-based engine (ignore any configured model)
    -h, --help       Show this help
    -V, --version    Show the version

KEYS (inside the TUI):
    1-5 / Tab        Dashboard, Radar, Briefing, Alerts, Help
    r                Refresh data now
    l                Locations: choose, add by name (a), remove (x)
    n / p            Next / previous saved location
    Radar tab:       arrows/hjkl pan, +/- zoom, space play/pause, , . step frames, c recenter
    q / Ctrl-C       Quit

DATA SOURCES (free, no API keys):
    Open-Meteo (forecast, geocoding), NWS + ECCC GeoMet (alerts), RainViewer (radar tiles)

CONFIG:
    ~/.config/weather-tui/config.toml   (override with WEATHER_TUI_CONFIG or --config)
    Cache: ~/.cache/weather-tui         (override with WEATHER_TUI_CACHE)

OPTIONAL MODEL (under the hood, never a chat UI):
    [ai]
    backend = \"auto\"                    # auto | rules | model
    base_url = \"http://127.0.0.1:11434/v1\"
    model = \"\"                          # e.g. \"llama3.2\"; empty = rules only
    api_key_env = \"WEATHER_TUI_AI_KEY\"   # optional, for hosted endpoints
";

struct Args {
    print: bool,
    locate: bool,
    config: Option<PathBuf>,
    place: Option<String>,
    no_ai: bool,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args { print: false, locate: false, config: None, place: None, no_ai: false };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("weather-tui {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--print" => args.print = true,
            "--locate" => args.locate = true,
            "--no-ai" => args.no_ai = true,
            "--config" => {
                let p = it.next().ok_or("--config needs a path")?;
                args.config = Some(PathBuf::from(p));
            }
            other if other.starts_with('-') => return Err(format!("Unknown option: {other} (try --help)")),
            other => {
                let place = other.trim();
                if place.is_empty() {
                    return Err("Place name is empty".into());
                }
                if args.place.is_some() {
                    return Err("Only one place can be given".into());
                }
                args.place = Some(place.to_string());
            }
        }
    }
    Ok(Some(args))
}

fn main() {
    let args = match parse_args() {
        Ok(Some(a)) => a,
        Ok(None) => return,
        Err(e) => {
            eprintln!("weather-tui: {e}");
            std::process::exit(2);
        }
    };
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("weather-tui: cannot start runtime: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = rt.block_on(run(args)) {
        eprintln!("weather-tui: {e}");
        std::process::exit(1);
    }
}

fn find_or_add_location(cfg: &mut Config, new_loc: SavedLocation) -> (usize, bool) {
    if let Some(i) = cfg.locations.iter().position(|l| {
        l.key() == new_loc.key() || (l.name.eq_ignore_ascii_case(&new_loc.name) && l.country_code.eq_ignore_ascii_case(&new_loc.country_code))
    }) {
        return (i, false);
    }
    cfg.locations.push(new_loc);
    (cfg.locations.len() - 1, true)
}

async fn run(args: Args) -> Result<(), String> {
    let path = args.config.unwrap_or_else(Config::default_path);
    let first_run = !path.exists();
    let (mut cfg, warn) = Config::load(&path);
    // --no-ai applies to this run only; it is never written back to the config file.
    let mut ai_cfg = cfg.ai.clone();
    if args.no_ai {
        ai_cfg.backend = AiBackendSetting::Rules;
    }
    let client = weather_tui::api::client();

    // Optional place from the command line: geocode, save, select.
    if let Some(place) = &args.place {
        match open_meteo::geocode(&client, place, 1).await {
            Ok(results) => match results.into_iter().next() {
                Some(g) => {
                    let new_loc = SavedLocation {
                        name: g.name,
                        region: g.admin1,
                        country: g.country,
                        country_code: g.country_code,
                        latitude: g.latitude,
                        longitude: g.longitude,
                        timezone: g.timezone,
                        home: false,
                    };
                    let label = new_loc.label();
                    let (idx, added) = find_or_add_location(&mut cfg, new_loc);
                    if added {
                        cfg.save(&path)?;
                    }
                    cfg.locations.swap(0, idx);
                    if let Err(e) = cfg.save(&path) {
                        eprintln!("weather-tui: warning: could not save config: {e}");
                    }
                    println!("Using {label}");
                }
                None => return Err(format!("No place found for \"{place}\"")),
            },
            Err(e) => return Err(format!("Location search failed: {e}")),
        }
    }

    // Auto-detect on first run (no config yet) and on --locate.
    let mut status_note = warn;
    let auto_locate = args.locate || (first_run && args.place.is_none());
    if auto_locate {
        let det = locate::detect(&client).await;
        if first_run && args.place.is_none() && !args.locate {
            // First run: the detected station is the only saved station.
            let mut loc = det.location.clone();
            loc.home = true;
            cfg.locations = vec![loc];
        } else {
            let idx = locate::apply_detection(&mut cfg, &det);
            if idx != 0 {
                let loc = cfg.locations.remove(idx);
                cfg.locations.insert(0, loc);
            }
        }
        status_note = match cfg.save(&path) {
            Ok(()) => Some(det.note.clone()),
            Err(e) => Some(format!("{} (could not save config: {e})", det.note)),
        };
    }

    let cache = Cache::new(Cache::default_dir());
    let intel = Arc::new(Intelligence::from_config(&ai_cfg));
    let mut app = App::new(path.clone(), cfg, intel);
    if let Some(saved) = cache.get::<weather_tui::ai::History>("history") {
        app.history = saved.value;
    }

    if args.print {
        return run_print(&mut app, &client, &cache, status_note).await;
    }
    if let Some(w) = status_note {
        app.status = w;
    }
    run_tui(&mut app, &client, &cache).await
}

// ---------- Data fetching ----------

fn spawn_refresh(app: &App, client: &reqwest::Client, cache: &Cache, tx: &mpsc::UnboundedSender<AppEvent>) {
    let loc = app.active_location().clone();
    let seq = app.seq;
    let official_first = app.config.official_first;
    let client = client.clone();
    let cache = cache.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let now = now_unix();
        // Official first, third-party always (cross-check partner and fallback).
        let chain = sources::fetch_forecast_sources(&client, &cache, &loc, official_first, now).await;
        let weather = if chain.sources.is_empty() {
            let msg = chain.errors.iter().map(|(s, e)| format!("{}: {e}", s.name)).collect::<Vec<_>>().join(" | ");
            Err(format!("all forecast sources failed ({msg})"))
        } else {
            Ok(chain)
        };
        let alerts = cached_fetch(&cache, &format!("alerts_{}", loc.key()), ALERTS_TTL, now, || {
            alerts::fetch_alerts(&client, loc.latitude, loc.longitude, &loc.country_code)
        })
        .await;
        let _ = tx.send(AppEvent::Refreshed { loc_key: loc.key(), seq, weather, alerts });
    });
}

fn spawn_model(app: &App, tx: &mpsc::UnboundedSender<AppEvent>) {
    let Some(data) = &app.data else { return };
    let loc = app.active_location().clone();
    let units = app.units();
    let seq = app.seq;
    let weather = data.weather.clone();
    let alerts = data.alerts.clone();
    let note = data.alerts_note.clone();
    let source = data.source;
    let crosscheck = data.crosscheck.clone();
    let radar_source = app.radar.source;
    let radar_an = app.radar.analysis.clone();
    let history = app.history.clone();
    let previous = app.previous_sample.clone();
    let intel = app.intel.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let ctx = ToolContext {
            location: &loc,
            units,
            weather: &weather,
            alerts: &alerts,
            alerts_note: note.as_deref(),
            radar: radar_an.as_ref(),
            source: Some(source),
            crosscheck: Some(&crosscheck),
            radar_source,
            now_unix: weather.now_unix(),
            history: Some(&history),
            previous: previous.as_ref(),
        };
        let briefing = intel.brief(&ctx).await;
        let _ = tx.send(AppEvent::Model { loc_key: loc.key(), seq, briefing });
    });
}

fn spawn_detect(client: &reqwest::Client, tx: &mpsc::UnboundedSender<AppEvent>) {
    let client = client.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let det = locate::detect(&client).await;
        let _ = tx.send(AppEvent::Located(det));
    });
}

fn spawn_geocode(client: &reqwest::Client, query: String, tx: &mpsc::UnboundedSender<AppEvent>) {
    let client = client.clone();
    let tx = tx.clone();
    tokio::spawn(async move {
        let result = open_meteo::geocode(&client, &query, 5).await;
        let _ = tx.send(AppEvent::Geocode { query, result });
    });
}

async fn radar_worker(
    client: reqwest::Client,
    cache: Cache,
    mut rx: watch::Receiver<Option<RadarRequest>>,
    tx: mpsc::UnboundedSender<AppEvent>,
) {
    let mut tiles: HashMap<(String, u8, u32, u32), Tile> = HashMap::new();
    let mut index: Option<(i64, RadarIndex)> = None;
    loop {
        if rx.changed().await.is_err() {
            break;
        }
        let Some(mut req) = rx.borrow_and_update().clone() else { continue };
        // Debounce: key repeat while panning produces a burst of requests; only
        // the newest one matters.
        loop {
            tokio::time::sleep(Duration::from_millis(120)).await;
            if rx.has_changed().unwrap_or(false) {
                match rx.borrow_and_update().clone() {
                    Some(newer) => req = newer,
                    None => break,
                }
            } else {
                break;
            }
        }
        let result = build_radar(&client, &cache, &req, &mut tiles, &mut index).await;
        if tx.send(AppEvent::Radar { loc_key: req.loc.key(), view: req.view, result }).is_err() {
            break;
        }
    }
}

async fn ensure_rv_index(
    client: &reqwest::Client,
    cache: &Cache,
    now: i64,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<(), String> {
    let need_index = match index {
        Some((at, _)) => !Cache::is_fresh(*at, now, RADAR_INDEX_TTL),
        None => true,
    };
    if need_index {
        match rainviewer::fetch_index(client).await {
            Ok(idx) => {
                cache.put("radar_index", now, &idx);
                *index = Some((now, idx));
            }
            Err(e) => {
                if index.is_none() {
                    if let Some(c) = cache.get::<RadarIndex>("radar_index") {
                        *index = Some((c.fetched_at, c.value));
                    }
                }
                if index.is_none() {
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

/// Download every missing tile for `frames` into the in-memory tile cache.
/// Returns (tiles needed, tiles fetched OK, first error).
async fn load_rv_tiles(
    client: &reqwest::Client,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    idx: &RadarIndex,
    view: &radar::RadarView,
    frames: &[RadarFrameRef],
) -> (usize, usize, Option<String>) {
    let needed = radar::tiles_needed(view, GRID_COLS, GRID_ROWS);
    let mut missing: Vec<(String, u8, u32, u32, String)> = Vec::new();
    for f in frames {
        for &(tz, x, y) in &needed {
            if !tiles.contains_key(&(f.path.clone(), tz, x, y)) {
                missing.push((f.path.clone(), tz, x, y, idx.tile_url(f, tz, x, y)));
            }
        }
    }
    let missing_count = missing.len();
    let mut set = JoinSet::new();
    for (path, tz, x, y, url) in missing {
        let client = client.clone();
        set.spawn(async move { (path, tz, x, y, rainviewer::fetch_tile(&client, &url).await) });
    }
    let mut ok_count = 0usize;
    let mut first_err: Option<String> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((path, tz, x, y, Ok(tile))) => {
                ok_count += 1;
                tiles.insert((path, tz, x, y), tile);
            }
            Ok((_, _, _, _, Err(e))) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(format!("tile task failed: {e}"));
                }
            }
        }
    }
    (missing_count, ok_count, first_err)
}

/// Third-party RainViewer loop (up to 12 past frames + nowcast frames).
async fn rainviewer_frames(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<Vec<radar::SampledFrame>, String> {
    let now = now_unix();
    ensure_rv_index(client, cache, now, index).await?;
    let idx = &index.as_ref().expect("index loaded above").1;

    // Last 12 past frames plus any nowcast frames (RainViewer sends nowcast only sometimes).
    let past: Vec<&RadarFrameRef> = idx.past().collect();
    let start = past.len().saturating_sub(12);
    let mut frames: Vec<RadarFrameRef> = past[start..].iter().map(|f| (*f).clone()).collect();
    frames.extend(idx.frames.iter().filter(|f| f.is_forecast).take(4).cloned());
    if frames.is_empty() {
        return Err("Radar index has no frames".into());
    }
    let (missing_count, ok_count, first_err) = load_rv_tiles(client, tiles, idx, &req.view, &frames).await;
    if missing_count > 0 && ok_count == 0 {
        return Err(first_err.unwrap_or_else(|| "Radar tiles could not be loaded".into()));
    }
    let mut sampled = Vec::with_capacity(frames.len());
    for f in &frames {
        let path = f.path.clone();
        let sf = radar::sample_frame_product(&req.view, GRID_COLS, GRID_ROWS, f.time, f.is_forecast, |z, x, y| {
            tiles.get(&(path.clone(), z, x, y))
        }, req.product);
        sampled.push(sf);
    }
    Ok(sampled)
}

/// Coverage share of the latest RainViewer frame (best effort, used only for the cross-check).
async fn rainviewer_latest_coverage(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<f64, String> {
    let now = now_unix();
    ensure_rv_index(client, cache, now, index).await?;
    let idx = &index.as_ref().expect("index loaded above").1;
    let latest = idx.past().last().cloned().ok_or("RainViewer index has no past frames")?;
    let frames = vec![latest];
    let (_, _, first_err) = load_rv_tiles(client, tiles, idx, &req.view, &frames).await;
    let f = &frames[0];
    let path = f.path.clone();
    let sf = radar::sample_frame(&req.view, GRID_COLS, GRID_ROWS, f.time, f.is_forecast, |z, x, y| {
        tiles.get(&(path.clone(), z, x, y))
    });
    if first_err.is_some() && sf.segs.iter().all(|s| s.is_none()) {
        return Err(first_err.unwrap_or_default());
    }
    Ok(radar::frame_coverage_pct(&sf))
}

async fn build_radar(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<RadarReady, String> {
    let now = now_unix();
    if tiles.len() > MAX_TILE_CACHE {
        tiles.clear();
    }

    // Official tier first: ECCC GeoMet radar mosaic (rain + snow), when it covers the view.
    let mut official_err: Option<String> = None;
    if req.official_first && radar_eccc::covers(req.view.center_lat, req.view.center_lon) {
        match radar_eccc::fetch_radar_frames(client, &req.view, GRID_COLS, GRID_ROWS, now, req.product).await {
            Ok(frames) if !frames.is_empty() => {
                let official_pct = radar::frame_coverage_pct(frames.last().expect("non-empty"));
                // Third-party coverage for the cross-check; failure just means no radar cross-check.
                let xcheck = match rainviewer_latest_coverage(client, cache, req, tiles, index).await {
                    Ok(third_pct) => Some(crosscheck::compare_radar_coverage(official_pct, third_pct)),
                    Err(_) => None,
                };
                return Ok(RadarReady { frames, source: SourceId::EcccRadar.info(), xcheck });
            }
            Ok(_) => official_err = Some("GeoMet radar returned no frames".into()),
            Err(e) => official_err = Some(e),
        }
    }

    // Third-party tier: RainViewer (fallback when official fails or does not cover).
    match rainviewer_frames(client, cache, req, tiles, index).await {
        Ok(frames) => Ok(RadarReady { frames, source: SourceId::RainViewer.info(), xcheck: None }),
        Err(e) => Err(match official_err {
            Some(oe) => format!("{oe}; RainViewer fallback failed: {e}"),
            None => e,
        }),
    }
}

// ---------- TUI ----------

async fn run_tui(app: &mut App, client: &reqwest::Client, cache: &Cache) -> Result<(), String> {
    use ratatui::crossterm::event::{DisableMouseCapture, EnableMouseCapture};
    use ratatui::crossterm::execute;

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AppEvent>();
    let (radar_tx, radar_rx) = watch::channel::<Option<RadarRequest>>(None);
    tokio::spawn(radar_worker(client.clone(), cache.clone(), radar_rx, ev_tx.clone()));

    let mouse_on = app.config.mouse;
    let mut terminal = ratatui::init();
    if mouse_on {
        // crossterm enables SGR mouse reporting (1006) plus button/drag/move tracking.
        let _ = execute!(std::io::stdout(), EnableMouseCapture);
    }
    // Restore the terminal on panic: mouse capture off, cursor back, main screen.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(
            std::io::stdout(),
            DisableMouseCapture,
            ratatui::crossterm::cursor::Show,
            ratatui::crossterm::terminal::LeaveAlternateScreen
        );
        ratatui::restore();
        prev_hook(info);
    }));

    // Input thread: blocking crossterm reads go straight into the event channel.
    let input_tx = ev_tx.clone();
    std::thread::spawn(move || loop {
        match ratatui::crossterm::event::read() {
            Ok(Event::Key(k)) => {
                if k.kind == KeyEventKind::Release {
                    continue;
                }
                if input_tx.send(AppEvent::Key(k)).is_err() {
                    break;
                }
            }
            Ok(Event::Mouse(m)) => {
                if input_tx.send(AppEvent::Mouse(m)).is_err() {
                    break;
                }
            }
            Ok(Event::Resize(w, h)) => {
                if input_tx.send(AppEvent::Resize(w, h)).is_err() {
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    });

    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let start = std::time::Instant::now();
    let mut run_err: Option<String> = None;

    // Quit cleanly on termination signals too; the terminal is restored below.
    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("signal handler: {e}"))?;
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .map_err(|e| format!("signal handler: {e}"))?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
        .map_err(|e| format!("signal handler: {e}"))?;

    loop {
        // Initial actions (first load) and any queued before the loop.
        drain_actions(app, client, cache, &ev_tx, &radar_tx);
        if app.quit {
            break;
        }
        if let Err(e) = terminal.draw(|f| ui::draw(f, app)) {
            run_err = Some(format!("draw failed: {e}"));
            break;
        }
        tokio::select! {
            maybe = ev_rx.recv() => {
                match maybe {
                    Some(ev) => {
                        handle_event(ev, app);
                        // Apply queued actions right after input so clicks feel immediate.
                        drain_actions(app, client, cache, &ev_tx, &radar_tx);
                    }
                    None => break,
                }
            }
            _ = sigterm.recv() => { app.quit = true; break; }
            _ = sighup.recv() => { app.quit = true; break; }
            _ = sigint.recv() => { app.quit = true; break; }
            _ = ticker.tick() => {
                app.on_tick(start.elapsed().as_millis() as i64);
            }
        }
    }
    if mouse_on {
        let _ = execute!(std::io::stdout(), DisableMouseCapture);
    }
    ratatui::restore();
    match run_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn handle_event(ev: AppEvent, app: &mut App) {
    match ev {
        AppEvent::Key(k) => app.handle_key(k),
        AppEvent::Mouse(m) => app.handle_mouse(m),
        AppEvent::Resize(_, _) => {}
        AppEvent::Refreshed { loc_key, seq, weather, alerts } => app.apply_refreshed(loc_key, seq, weather, alerts),
        AppEvent::Model { loc_key, seq, briefing } => app.apply_model(loc_key, seq, briefing),
        AppEvent::Radar { loc_key, view, result } => app.apply_radar(loc_key, view, result),
        AppEvent::Geocode { query, result } => app.apply_geocode(query, result),
        AppEvent::Point { lat, lon, result } => app.apply_point_forecast(lat, lon, result),
        AppEvent::Located(det) => app.apply_located(det),
        AppEvent::Tick(_) => {}
    }
}

fn drain_actions(
    app: &mut App,
    client: &reqwest::Client,
    cache: &Cache,
    tx: &mpsc::UnboundedSender<AppEvent>,
    radar_tx: &watch::Sender<Option<RadarRequest>>,
) {
    for action in app.take_actions() {
        match action {
            Action::Quit => app.quit = true,
            Action::FetchData => spawn_refresh(app, client, cache, tx),
            Action::Model => spawn_model(app, tx),
            Action::Radar(req) => {
                let _ = radar_tx.send(Some(req));
            }
            Action::RefreshRadar => {
                let req = RadarRequest {
                    loc: app.active_location().clone(),
                    view: app.radar.view,
                    product: app.config.radar_product,
                    official_first: app.config.official_first,
                };
                let _ = radar_tx.send(Some(req));
            }
            Action::SaveConfig => {
                if let Err(e) = app.config.save(&app.config_path) {
                    app.status = format!("Could not save config: {e}");
                }
            }
            Action::SaveHistory => {
                cache.put("history", weather_tui::api::now_unix(), &app.history);
            }
            Action::Geocode(q) => spawn_geocode(client, q, tx),
            Action::CopyText(text) => {
                // OSC 52: terminal sets the clipboard; works locally and over SSH.
                use std::io::Write;
                let seq = weather_tui::clipboard::osc52(&text);
                let mut out = std::io::stdout();
                let _ = out.write_all(seq.as_bytes());
                let _ = out.flush();
            }
            Action::PointForecast { lat, lon, loc } => spawn_point_forecast(client.clone(), cache.clone(), loc, lat, lon, tx.clone()),
            Action::DetectLocation => spawn_detect(client, tx),
        }
    }
}

fn spawn_point_forecast(
    client: reqwest::Client,
    cache: Cache,
    loc: SavedLocation,
    lat: f64,
    lon: f64,
    tx: mpsc::UnboundedSender<AppEvent>,
) {
    tokio::spawn(async move {
        let now = now_unix();
        let chain = sources::fetch_forecast_sources(&client, &cache, &loc, true, now).await;
        let result = if chain.sources.is_empty() {
            let msg = chain.errors.iter().map(|(s, e)| format!("{}: {e}", s.name)).collect::<Vec<_>>().join(" | ");
            Err(format!("all forecast sources failed ({msg})"))
        } else {
            Ok(chain)
        };
        let _ = tx.send(AppEvent::Point { lat, lon, result });
    });
}

// ---------- --print mode ----------

async fn run_print(app: &mut App, client: &reqwest::Client, cache: &Cache, note: Option<String>) -> Result<(), String> {
    let loc = app.active_location().clone();
    let now = now_unix();
    let chain = sources::fetch_forecast_sources(client, cache, &loc, app.config.official_first, now).await;
    if chain.sources.is_empty() {
        let msg = chain.errors.iter().map(|(s, e)| format!("{}: {e}", s.name)).collect::<Vec<_>>().join(" | ");
        return Err(format!("all forecast sources failed ({msg})"));
    }
    let now_ref = crosscheck::reference_time(&chain.sources);
    let cc = crosscheck::build_crosscheck(&chain.sources, None, now_ref);
    let primary = cc
        .preferred
        .and_then(|p| chain.sources.iter().find(|s| s.source.id == p.id))
        .unwrap_or(&chain.sources[0]);
    let weather = primary.data.clone();
    let weather_stale = primary.stale;
    let source = primary.source;
    let alerts_res = match cached_fetch(cache, &format!("alerts_{}", loc.key()), ALERTS_TTL, now, || {
        alerts::fetch_alerts(client, loc.latitude, loc.longitude, &loc.country_code)
    })
    .await
    {
        Ok((r, _)) => r,
        Err(e) => alerts::AlertsResult { alerts: Vec::new(), note: Some(format!("Alert feed unavailable: {e}")) },
    };

    app.data = Some(LocationData {
        weather,
        alerts: alerts_res.alerts,
        alerts_note: alerts_res.note,
        alerts_error: None,
        alerts_checked: true,
        weather_stale,
        alerts_stale: false,
        briefing: Briefing {
            source: weather_tui::ai::BriefSource::Rules,
            headline: String::new(),
            next12h: String::new(),
            changes: String::new(),
            history: String::new(),
            commute: String::new(),
            flags: Vec::new(),
            radar_hint: String::new(),
            generated_at: 0,
            note: None,
            crosscheck: Vec::new(),
        },
        source,
        all_sources: chain.sources.clone(),
        source_errors: chain.errors.clone(),
        crosscheck: cc,
    });

    // Radar (best effort): official GeoMet first, RainViewer fallback.
    let mut tiles = HashMap::new();
    let mut index = None;
    let req = RadarRequest {
        loc: loc.clone(),
        view: app.radar.view,
        product: app.config.radar_product,
        official_first: app.config.official_first,
    };
    match build_radar(client, cache, &req, &mut tiles, &mut index).await {
        Ok(ready) => {
            app.radar.frames = ready.frames;
            app.radar.index = app.radar.frames.len().saturating_sub(1);
            app.radar.analysis = radar::analyze(&app.radar.frames, loc.latitude, loc.longitude);
            app.radar.ready = true;
            app.radar.source = Some(ready.source);
            app.radar.xcheck = ready.xcheck.clone();
            if let Some(d) = app.data.as_mut() {
                let now_ref = crosscheck::reference_time(&d.all_sources);
                let cc = crosscheck::build_crosscheck(&d.all_sources, ready.xcheck.as_ref(), now_ref);
                d.crosscheck = cc;
            }
        }
        Err(e) => app.radar.error = Some(e),
    }

    // Briefing: rules, then model when configured.
    let ctx = app.tool_ctx().ok_or("No weather data")?;
    let briefing = app.intel.brief(&ctx).await;
    drop(ctx);
    if let Some(d) = app.data.as_mut() {
        d.briefing = briefing;
    }

    print_report(app, note);
    Ok(())
}

fn print_report(app: &App, note: Option<String>) {
    let loc = app.active_location();
    let units = app.units();
    let Some(d) = &app.data else { return };
    let w = &d.weather;

    println!("Weather TUI — {} ({:.4}, {:.4}) · units {}", loc.label(), loc.latitude, loc.longitude, units.temp_unit());
    println!(
        "Source: {} · local time {} ({}){}",
        d.source.label(),
        w.current.time.format("%Y-%m-%d %H:%M"),
        w.timezone_abbreviation,
        if d.weather_stale { " · CACHED (offline)" } else { "" }
    );
    println!("Cross-check: {} — confidence {} ({}/100); preferred {}", d.crosscheck.summary, d.crosscheck.confidence.label(), d.crosscheck.score, d.crosscheck.preferred.map(|p| p.tag()).unwrap_or_else(|| "none".into()));
    for r in &d.crosscheck.reasons {
        println!("  why: {r}");
    }
    println!("Sources tried: {}", d.all_sources.iter().map(|s| s.source.tag()).collect::<Vec<_>>().join(", "));
    for (s, e) in &d.source_errors {
        println!("  unavailable: {} — {e}", s.tag());
    }
    if let Some(n) = note {
        println!("Note: {n}");
    }
    println!();
    println!("CURRENT");
    for line in current_print_lines(app) {
        println!("  {line}");
    }
    println!();
    println!("NEXT 12 HOURS");
    println!("  {:<6} {:<2} {:>6} {:>7} {:>5} {:>9} {:>12} {:>10}", "Time", "", "Temp", "Feels", "P%", "Precip", "Wind", "Gust");
    for h in w.next_hours(12) {
        let precip = if h.snow_cm >= 0.05 {
            units.fmt_snow(h.snow_cm)
        } else if h.rain_mm >= 0.05 {
            units.fmt_precip(h.rain_mm)
        } else {
            "-".into()
        };
        let prob = h.precip_prob.map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into());
        println!(
            "  {:<6} {:<2} {:>6} {:>7} {:>5} {:>9} {:>12} {:>10}  {}",
            h.time.format("%H:%M"),
            weather_tui::wmo::glyph(h.code, true),
            units.fmt_temp_short(h.temp_c),
            units.fmt_temp_short(h.feels_c),
            prob,
            precip,
            format!("{} {}", weather_tui::units::compass(h.wind_dir_deg), units.fmt_wind(h.wind_kmh)),
            h.gust_kmh.map(|g| units.fmt_wind(g)).unwrap_or_default(),
            weather_tui::wmo::describe(h.code)
        );
    }
    println!();
    println!("DAILY");
    for (i, day) in w.upcoming_days().iter().enumerate() {
        let name = if i == 0 { "Today".to_string() } else { day.date.format("%a %d").to_string() };
        println!(
            "  {:<7} {:>5} / {:<5} P{:>3}%  {:<22} snow {} rain {}",
            name,
            units.fmt_temp_short(day.tmax_c),
            units.fmt_temp_short(day.tmin_c),
            day.precip_prob_max.unwrap_or(0.0).round(),
            weather_tui::wmo::describe(day.code),
            units.fmt_snow(day.snow_sum_cm),
            units.fmt_precip(day.rain_sum_mm)
        );
    }
    println!();
    println!("BRIEFING [{}]", d.briefing.source.label());
    println!("  Headline: {}", d.briefing.headline);
    println!("  Next 12h: {}", d.briefing.next12h);
    println!("  Commute:  {}", d.briefing.commute);
    println!("  Changed:  {}", d.briefing.changes);
    println!("  History:  {}", d.briefing.history);
    if d.briefing.flags.is_empty() {
        println!("  Flags:    none");
    } else {
        for f in &d.briefing.flags {
            println!("  [{}] {} — {}", f.level.tag(), f.title, f.detail);
        }
    }
    println!("  Radar:    {}", d.briefing.radar_hint);
    if let Some(n) = &d.briefing.note {
        println!("  Note:     {n}");
    }
    println!();
    println!("SOURCE CROSS-CHECK [{} {}/100]", d.crosscheck.confidence.label(), d.crosscheck.score);
    for line in &d.briefing.crosscheck {
        println!("  {line}");
    }
    println!();
    println!("ALERTS [{}]", if loc.country_code.eq_ignore_ascii_case("CA") { "ECCC GeoMet" } else if loc.country_code.eq_ignore_ascii_case("US") { "NWS" } else { "none for this country" });
    if d.alerts.is_empty() {
        println!("  No active alerts.");
        if let Some(n) = &d.alerts_note {
            println!("  {n}");
        }
    } else {
        let now = weather_tui::api::now_unix();
        for (i, a) in d.alerts.iter().enumerate() {
            let time_note = a.time_phrase(now);
            println!("  #{} [{} · {}] {}", i + 1, a.source, a.severity, a.event);
            println!("    Areas: {}", a.areas);
            println!(
                "    Expires: {}  Ends: {}{}",
                a.expires,
                a.ends,
                if time_note.is_empty() { String::new() } else { format!("  ({time_note})") }
            );
            println!("    What it means: {}", weather_tui::api::alerts::alert_meaning(a, units));
            for line in a.description.lines().take(8) {
                println!("    {}", line.trim());
            }
        }
    }
    println!();
    println!("RADAR [{}]", app.radar.source.map(|s| s.label()).unwrap_or_else(|| "no source".into()));
    if let Some(x) = &app.radar.xcheck {
        println!("  Coverage cross-check: [{}] {}", x.status.tag(), x.note);
    }
    match (&app.radar.analysis, app.radar.frames.last()) {
        (Some(an), Some(frame)) => {
            let local = w.unix_to_local(an.frame_time).format("%a %H:%M").to_string();
            println!(
                "  {} frames over {} min · latest frame {} local · view {} km across (zoom {}, {:.2} km per cell)",
                an.frame_count,
                an.frame_span_min,
                local,
                format!("{:.0}", an.view.width_km(GRID_COLS)),
                an.view.zoom,
                an.view.cell_km()
            );
            println!(
                "  Echo covers {:.1}% of view · peak {} · at location {} · nearest echo {}",
                an.coverage_pct,
                radar::level_label(an.max_level),
                radar::level_label(an.at_location_level),
                match an.nearest_km {
                    Some(km) => format!("{} {}", units.fmt_distance(km), weather_tui::units::compass_word(an.nearest_bearing_deg.unwrap_or(0.0))),
                    None => "none".into(),
                }
            );
            if let (Some(dir), Some(speed)) = (an.motion_dir_deg, an.motion_speed_kmh) {
                println!("  Motion: moving {} at {}", weather_tui::units::compass_word(dir), units.fmt_wind(speed));
            }
            println!("  Track: {:?} · ETA: {} min", an.track, an.precip_eta_min.map(|m| format!("{m:.0}")).unwrap_or_else(|| "-".into()));
            println!();
            for line in ui::radar_lines(app, frame, 64, 13, loc.latitude, loc.longitude) {
                let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                println!("  {}", text.trim_end());
            }
            println!("  (● = {}, block picture uses half blocks; colours show in the TUI)", loc.name);
        }
        _ => {
            println!("  Radar unavailable: {}", app.radar.error.as_deref().unwrap_or("no frames"));
        }
    }
}

fn current_print_lines(app: &App) -> Vec<String> {
    let Some(d) = &app.data else { return Vec::new() };
    let units = app.units();
    let c = &d.weather.current;
    let mut out = Vec::new();
    out.push(format!(
        "{} {}  {}",
        weather_tui::wmo::glyph(c.code, c.is_day),
        units.fmt_temp(c.temp_c),
        weather_tui::wmo::describe(c.code)
    ));
    out.push(format!(
        "Feels like {} · Humidity {} · Wind {} {} · Gusts {} · Clouds {} · Pressure {}",
        units.fmt_temp(c.feels_c),
        c.humidity.map(|h| format!("{h:.0}%")).unwrap_or_else(|| "-".into()),
        weather_tui::units::compass(c.wind_dir_deg),
        units.fmt_wind(c.wind_kmh),
        c.gust_kmh.map(|g| units.fmt_wind(g)).unwrap_or_else(|| "-".into()),
        c.cloud_pct.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "-".into()),
        c.pressure_hpa.map(|p| units.fmt_pressure(p)).unwrap_or_else(|| "-".into()),
    ));
    if let Some(t) = d.weather.today() {
        out.push(format!(
            "Today {} / {} · sunrise {} · sunset {} · UV max {}",
            units.fmt_temp(t.tmax_c),
            units.fmt_temp(t.tmin_c),
            t.sunrise.get(11..16).unwrap_or("-"),
            t.sunset.get(11..16).unwrap_or("-"),
            t.uv_max.map(|u| format!("{u:.1}")).unwrap_or_else(|| "-".into()),
        ));
    }
    out
}
