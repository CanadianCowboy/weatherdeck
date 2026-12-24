//! Terminal drawing. Every function here only reads `App`; no I/O.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::ai::rules::FlagLevel;
use crate::app::{App, InputMode, LoadState, Tab};
use crate::radar::{self, level_label, Track};
use crate::units::{compass, compass_word, Units};
use crate::wmo;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn spinner(app: &App) -> &'static str {
    SPINNER[app.spinner % SPINNER.len()]
}

fn base_style() -> Style {
    Style::default()
}

fn title_style() -> Style {
    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn block(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_style(dim())
        .title(Span::styled(format!(" {} ", title.into()), title_style()))
}

fn rgb(px: [u8; 4]) -> Color {
    Color::Rgb(px[0], px[1], px[2])
}

fn severity_color(sev: &str) -> Color {
    match sev {
        "extreme" => Color::Magenta,
        "severe" => Color::Red,
        "moderate" | "watch" => Color::Yellow,
        _ => Color::Cyan,
    }
}

fn flag_color(level: FlagLevel) -> Color {
    match level {
        FlagLevel::Warning => Color::Red,
        FlagLevel::Watch => Color::Yellow,
        FlagLevel::Info => Color::Cyan,
    }
}

/// Entry point: draw the whole screen.
pub fn draw(f: &mut Frame, app: &App) {
    let area = f.area();
    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new("Terminal too small").style(base_style());
        f.render_widget(msg, area);
        return;
    }
    let chunks = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(1),
    ])
    .split(area);
    draw_header(f, app, chunks[0]);
    match app.tab {
        Tab::Dashboard => draw_dashboard(f, app, chunks[1]),
        Tab::Radar => draw_radar(f, app, chunks[1]),
        Tab::Briefing => draw_briefing(f, app, chunks[1]),
        Tab::Alerts => draw_alerts(f, app, chunks[1]),
        Tab::Help => draw_help(f, app, chunks[1]),
    }
    draw_footer(f, app, chunks[2]);
    if app.mode != InputMode::Normal {
        draw_location_popup(f, app, area);
    }
}

// ---------- Header / footer ----------

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let loc = app.active_location();
    let units = app.units();
    let mut line1: Vec<Span> = vec![
        Span::styled(" Weather TUI ", Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled(loc.label(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
    ];
    if let Some(d) = &app.data {
        let c = &d.weather.current;
        line1.push(Span::styled(
            format!("  {} {}", wmo::glyph(c.code, c.is_day), units.fmt_temp(c.temp_c)),
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ));
        line1.push(Span::raw(" "));
        line1.push(Span::styled(wmo::describe(c.code).to_string(), Style::default().fg(Color::Gray)));
        line1.push(Span::styled(
            format!("  ·  updated {} local", c.time.format("%H:%M")),
            dim(),
        ));
        if d.weather_stale {
            line1.push(Span::styled("  ·  CACHED (offline)", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)));
        }
    } else if matches!(app.load_state, LoadState::Loading) {
        line1.push(Span::styled(format!("  {} loading…", spinner(app)), Style::default().fg(Color::Yellow)));
    } else if let LoadState::Error(_) = &app.load_state {
        line1.push(Span::styled("  offline / error", Style::default().fg(Color::Red)));
    }
    f.render_widget(Paragraph::new(Line::from(line1)), Rect { x: area.x, y: area.y, width: area.width, height: 1 });

    let mut tabs: Vec<Span> = vec![Span::raw(" ")];
    for t in Tab::ALL {
        let active = t == app.tab;
        let style = if active {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        tabs.push(Span::styled(format!(" {} {} ", t.index() + 1, t.title()), style));
        tabs.push(Span::raw(" "));
    }
    if let Some(d) = &app.data {
        if !d.alerts.is_empty() {
            let urgent = d.alerts.iter().any(|a| a.is_urgent());
            tabs.push(Span::styled(
                format!(" ! {} alert{} ", d.alerts.len(), if d.alerts.len() == 1 { "" } else { "s" }),
                Style::default()
                    .fg(if urgent { Color::White } else { Color::Black })
                    .bg(if urgent { Color::Red } else { Color::Yellow })
                    .add_modifier(Modifier::BOLD),
            ));
        }
    }
    f.render_widget(Paragraph::new(Line::from(tabs)), Rect { x: area.x, y: area.y + 1, width: area.width, height: 1 });
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let text = if !app.status.is_empty() {
        Span::styled(format!(" {}", app.status), Style::default().fg(Color::Yellow))
    } else {
        let hint = match app.mode {
            InputMode::AddLocation => "Type a place name · Enter search · Esc cancel",
            InputMode::LocationPicker => "↑/↓ choose · Enter use · a add · x remove · Esc cancel",
            InputMode::Normal => match app.tab {
                Tab::Dashboard => "1-5 tabs · r refresh · l locations · n/p next/prev · q quit",
                Tab::Radar => "←↑↓→ pan · +/- zoom · space play/pause · , . step · c recenter · r refresh · q quit",
                Tab::Briefing => "↑/↓ scroll · r refresh · 1-5 tabs · q quit",
                Tab::Alerts => "↑/↓ scroll · r refresh · 1-5 tabs · q quit",
                Tab::Help => "1-5 tabs · q quit",
            },
        };
        Span::styled(format!(" {hint}"), dim())
    };
    f.render_widget(Paragraph::new(Line::from(text)), area);
}

// ---------- Dashboard ----------

fn centered_message(f: &mut Frame, area: Rect, title: &str, text: String, color: Color) {
    let p = Paragraph::new(text)
        .block(block(title))
        .wrap(Wrap { trim: false })
        .style(Style::default().fg(color))
        .alignment(Alignment::Left);
    let inner = Rect { x: area.x + 1, y: area.y + 1, width: area.width.saturating_sub(2), height: area.height.saturating_sub(2) };
    f.render_widget(Block::default().borders(Borders::ALL).border_style(dim()).title(Span::styled(format!(" {title} "), title_style())), area);
    f.render_widget(p, inner);
}

fn draw_dashboard(f: &mut Frame, app: &App, area: Rect) {
    let loc = app.active_location();
    let units = app.units();
    match &app.load_state {
        LoadState::Error(e) => {
            centered_message(
                f,
                area,
                "Weather unavailable",
                format!("Could not load weather for {}.\n\n{e}\n\nPress r to retry, or l to choose another location.", loc.label()),
                Color::Red,
            );
            return;
        }
        LoadState::Loading if app.data.is_none() => {
            centered_message(
                f,
                area,
                "Loading",
                format!("Loading weather for {}… {}", loc.label(), spinner(app)),
                Color::Yellow,
            );
            return;
        }
        _ => {}
    }
    let Some(data) = &app.data else { return };

    let banner_h = if data.alerts.is_empty() { 0 } else { 1 };
    let rows = Layout::vertical([Constraint::Length(banner_h), Constraint::Min(4)]).split(area);
    if !data.alerts.is_empty() {
        let first = &data.alerts[0];
        let mut spans = vec![
            Span::styled(" ! ", Style::default().fg(Color::Black).bg(severity_color(&first.severity)).add_modifier(Modifier::BOLD)),
            Span::raw(" "),
            Span::styled(first.event.clone(), Style::default().fg(severity_color(&first.severity)).add_modifier(Modifier::BOLD)),
            Span::raw(format!(" ({})", first.source)),
        ];
        if !first.areas.is_empty() {
            spans.push(Span::styled(format!(" — {}", first.areas), Style::default().fg(Color::Gray)));
        }
        if data.alerts.len() > 1 {
            spans.push(Span::styled(format!("  (+{} more · press 4)", data.alerts.len() - 1), Style::default().fg(Color::Yellow)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), rows[0]);
    }

    let cols = Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)]).split(rows[1]);
    let left = Layout::vertical([Constraint::Length(8), Constraint::Min(4)]).split(cols[0]);
    let right = Layout::vertical([Constraint::Percentage(58), Constraint::Percentage(42)]).split(cols[1]);

    // Current conditions.
    let current_block = block("Now");
    let inner = current_block.inner(left[0]);
    f.render_widget(current_block, left[0]);
    f.render_widget(Paragraph::new(current_lines(app, units, inner.width)).wrap(Wrap { trim: false }), inner);

    // Briefing snippet.
    let source = if data.briefing.edited_by_model() {
        format!("Briefing · {}", data.briefing.source.label())
    } else if app.model_waiting {
        "Briefing · rule-based (model thinking…)".to_string()
    } else {
        "Briefing · rule-based".to_string()
    };
    let snippet_block = block(source);
    let inner = snippet_block.inner(left[1]);
    f.render_widget(snippet_block, left[1]);
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(data.briefing.headline.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD))));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Commute  ", title_style()),
        Span::raw(data.briefing.commute.clone()),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("Radar  ", title_style()),
        Span::raw(data.briefing.radar_hint.clone()),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("Press 3 for the full briefing · 2 for live radar", dim())));
    f.render_widget(Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }), inner);

    // Hourly.
    let hourly_block = block("Hourly forecast");
    let inner = hourly_block.inner(right[0]);
    f.render_widget(hourly_block, right[0]);
    let mut lines: Vec<Line> = Vec::new();
    if inner.height > 1 {
        lines.push(Line::from(Span::styled(
            format!("{:<6}{:<2}{:>6}{:>7}{:>6}{:>7}  {:<7}{:<5}", "Time", "", "Temp", "Feels", "P%", "Precip", "Wind", "Gust"),
            dim(),
        )));
        let max_rows = (inner.height as usize).saturating_sub(1);
        for h in data.weather.next_hours(24).iter().take(max_rows) {
            let rain = if h.snow_cm >= 0.05 { units.fmt_snow(h.snow_cm) } else if h.rain_mm >= 0.05 { units.fmt_precip(h.rain_mm) } else { "-".to_string() };
            let prob = h.precip_prob.map(|p| format!("{:.0}", p)).unwrap_or_else(|| "-".into());
            let wave = if h.wind_kmh >= 30.0 { Style::default().fg(Color::Yellow) } else { base_style() };
            lines.push(Line::from(vec![
                Span::styled(format!("{:<6}", h.time.format("%H:%M")), Style::default().fg(Color::White)),
                Span::styled(format!("{:<2}", wmo::glyph(h.code, h.uv.unwrap_or(0.0) > 0.0 || (h.time.format("%H").to_string().parse::<u32>().unwrap_or(12) >= 8 && h.time.format("%H").to_string().parse::<u32>().unwrap_or(12) < 17))), Style::default().fg(Color::Cyan)),
                Span::styled(format!("{:>6}", units.fmt_temp_short(h.temp_c)), Style::default().fg(Color::Yellow)),
                Span::styled(format!("{:>7}", units.fmt_temp_short(h.feels_c)), dim()),
                Span::styled(format!("{:>6}", prob), if h.precip_prob.unwrap_or(0.0) >= 40.0 { Style::default().fg(Color::LightBlue) } else { dim() }),
                Span::styled(format!("{:>7}", rain), if rain != "-" { Style::default().fg(Color::LightBlue) } else { dim() }),
                Span::styled(format!("  {:<7}", format!("{} {}", compass(h.wind_dir_deg), units.fmt_wind(h.wind_kmh))), wave),
                Span::styled(format!("{:<5}", h.gust_kmh.map(|g| units.fmt_wind(g)).unwrap_or_default()), dim()),
            ]));
        }
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);

    // Daily.
    let daily_block = block("Daily forecast");
    let inner = daily_block.inner(right[1]);
    f.render_widget(daily_block, right[1]);
    let mut lines: Vec<Line> = Vec::new();
    if inner.height > 1 {
        lines.push(Line::from(Span::styled(
            format!("{:<9}{:>13}  {:>4}  {:<26}{}", "Day", "High / Low", "P%", "Conditions", "Snow/Rain"),
            dim(),
        )));
        for (i, d) in data.weather.upcoming_days().into_iter().enumerate() {
            let day = if i == 0 { "Today".to_string() } else { d.date.format("%a %d").to_string() };
            let amount = if d.snow_sum_cm >= 0.1 { units.fmt_snow(d.snow_sum_cm) } else if d.rain_sum_mm >= 0.1 { units.fmt_precip(d.rain_sum_mm) } else { "-".to_string() };
            let prob = d.precip_prob_max.map(|p| format!("{:.0}", p)).unwrap_or_else(|| "-".into());
            let hi = units.fmt_temp_short(d.tmax_c);
            let lo = units.fmt_temp_short(d.tmin_c);
            lines.push(Line::from(vec![
                Span::styled(format!("{:<9}", day), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                Span::styled(format!("{:>6} / {:<5}", hi, lo), Style::default().fg(Color::Yellow)),
                Span::styled(format!("  {:>4}", prob), if d.precip_prob_max.unwrap_or(0.0) >= 40.0 { Style::default().fg(Color::LightBlue) } else { dim() }),
                Span::raw("  "),
                Span::styled(format!("{:<28}", format!("{} {}", wmo::glyph(d.code, true), wmo::describe(d.code))), base_style()),
                Span::styled(amount, dim()),
            ]));
        }
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

fn current_lines(app: &App, units: Units, _width: u16) -> Vec<Line<'static>> {
    let Some(data) = &app.data else { return Vec::new() };
    let c = &data.weather.current;
    let mut lines = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(format!("{} {}", wmo::glyph(c.code, c.is_day), units.fmt_temp(c.temp_c)), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(wmo::describe(c.code).to_string(), Style::default().fg(Color::White)),
    ]));
    lines.push(Line::from(vec![
        Span::raw("Feels like "),
        Span::styled(units.fmt_temp(c.feels_c), Style::default().fg(Color::Yellow)),
        Span::styled(
            format!("   Humidity {}", c.humidity.map(|h| format!("{h:.0}%")).unwrap_or_else(|| "-".into())),
            Style::default().fg(Color::Gray),
        ),
    ]));
    let gust = c.gust_kmh.map(|g| format!(" · Gusts {}", units.fmt_wind(g))).unwrap_or_default();
    let wind_style = if c.wind_kmh >= 30.0 || c.gust_kmh.unwrap_or(0.0) >= 50.0 { Style::default().fg(Color::Yellow) } else { base_style() };
    lines.push(Line::from(Span::styled(
        format!("Wind {} {}{}", compass(c.wind_dir_deg), units.fmt_wind(c.wind_kmh), gust),
        wind_style,
    )));
    let now_slot = data.weather.hourly.get(data.weather.now_idx);
    let vis = now_slot.and_then(|h| h.visibility_m).map(|m| format!("Vis {} · ", units.fmt_visibility(m))).unwrap_or_default();
    let uv = now_slot.and_then(|h| h.uv).map(|u| format!("UV {u:.1}")).unwrap_or_default();
    let pressure = c.pressure_hpa.map(|p| format!(" · {}", units.fmt_pressure(p))).unwrap_or_default();
    lines.push(Line::from(Span::styled(
        format!("{vis}{uv}{pressure}"),
        Style::default().fg(Color::Gray),
    )));
    if let Some(t) = data.weather.today() {
        let rise = t.sunrise.get(11..16).unwrap_or("");
        let set = t.sunset.get(11..16).unwrap_or("");
        lines.push(Line::from(Span::styled(
            format!(
                "Today {} / {}   ↑{} ↓{}",
                units.fmt_temp(t.tmax_c),
                units.fmt_temp(t.tmin_c),
                rise,
                set
            ),
            Style::default().fg(Color::Gray),
        )));
    }
    lines
}

// ---------- Radar ----------

fn draw_radar(f: &mut Frame, app: &App, area: Rect) {
    let loc = app.active_location();
    let units = app.units();
    let parts = Layout::vertical([Constraint::Min(5), Constraint::Length(7)]).split(area);
    let grid_area = parts[0];
    let radar_block = block(format!("Radar · {}", loc.label()));
    let inner = radar_block.inner(grid_area);
    f.render_widget(radar_block, grid_area);

    let frame = if app.radar.frames.is_empty() { None } else { Some(&app.radar.frames[app.radar.index.min(app.radar.frames.len() - 1)]) };

    match frame {
        None => {
            let msg = if let Some(e) = &app.radar.error {
                format!("Radar unavailable: {e}\nPress r to retry.")
            } else {
                format!("Loading radar frames… {}", spinner(app))
            };
            let color = if app.radar.error.is_some() { Color::Red } else { Color::Yellow };
            let p = Paragraph::new(msg).style(Style::default().fg(color)).wrap(Wrap { trim: false });
            f.render_widget(p, inner);
        }
        Some(frame) => {
            let lines = radar_lines(app, frame, inner.width as usize, inner.height as usize, loc.latitude, loc.longitude);
            f.render_widget(Paragraph::new(Text::from(lines)), inner);
        }
    }

    // Info panel.
    let mut lines: Vec<Line> = Vec::new();
    let playing = if app.radar.playing { "LOOP ON" } else { "PAUSED" };
    if let Some(frame) = frame {
        let n = app.radar.frames.len();
        let idx = app.radar.index.min(n - 1);
        let local = match &app.data {
            Some(d) => d.weather.unix_to_local(frame.time).format("%a %H:%M").to_string(),
            None => format!("{} UTC", chrono::DateTime::from_timestamp(frame.time, 0).map(|d| d.format("%H:%M").to_string()).unwrap_or_default()),
        };
        let kind = if frame.is_forecast { "forecast" } else if idx == n - 1 { "latest" } else { "past" };
        let updating = if app.radar.loading { format!("  {} updating…", spinner(app)) } else { String::new() };
        lines.push(Line::from(vec![
            Span::styled(format!(" Frame {}/{} · {local} ({kind}) ", idx + 1, n), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
            Span::styled(format!("· last {} min of frames ", app.radar.frames.len().saturating_sub(1) * 10), dim()),
            Span::styled(format!("· {playing}"), Style::default().fg(Color::Green)),
            Span::styled(updating, Style::default().fg(Color::Yellow)),
        ]));
    } else {
        lines.push(Line::from(Span::styled(format!(" Radar · {playing}"), dim())));
    }
    let v = &app.radar.view;
    let lon_dir = if v.center_lon >= 0.0 { "E" } else { "W" };
    let lat_dir = if v.center_lat >= 0.0 { "N" } else { "S" };
    lines.push(Line::from(Span::styled(
        format!(
            " Zoom {} · {:.2} km per cell · {:.0} km across · center {:.2}°{} {:.2}°{}",
            v.zoom,
            v.cell_km(),
            v.width_km(radar::GRID_COLS),
            v.center_lat.abs(),
            lat_dir,
            v.center_lon.abs(),
            lon_dir
        ),
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(vec![
        Span::styled(" Legend: ", dim()),
        Span::styled("▀▀ light ", Style::default().fg(Color::Rgb(110, 200, 235))),
        Span::styled("▀▀ moderate ", Style::default().fg(Color::Rgb(255, 210, 0))),
        Span::styled("▀▀ heavy ", Style::default().fg(Color::Rgb(255, 100, 0))),
        Span::styled("▀▀ very heavy ", Style::default().fg(Color::Rgb(255, 0, 255))),
        Span::styled("● your location", Style::default().fg(Color::Yellow)),
    ]));
    let hint = match &app.data {
        Some(d) => d.briefing.radar_hint.clone(),
        None => "Radar frames load independently of the forecast.".to_string(),
    };
    let analysis_note = app.radar.analysis.as_ref().map(|a| radar_stats_line(a, units)).unwrap_or_default();
    lines.push(Line::from(Span::styled(format!(" {hint}"), Style::default().fg(Color::White))));
    if !analysis_note.is_empty() {
        lines.push(Line::from(Span::styled(format!(" {analysis_note}"), dim())));
    }
    if let Some(e) = &app.radar.error {
        lines.push(Line::from(Span::styled(format!(" Radar update failed: {e}"), Style::default().fg(Color::Red))));
    }
    f.render_widget(Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }), parts[1]);
}

fn radar_stats_line(a: &radar::RadarAnalysis, units: Units) -> String {
    let mut parts = vec![format!("Echo covers {:.0}% of view, peak {}", a.coverage_pct, level_label(a.max_level))];
    if a.at_location_level > 0 {
        parts.push(format!("at location: {}", level_label(a.at_location_level)));
    } else if let Some(km) = a.nearest_km {
        parts.push(format!(
            "nearest echo {} {}",
            units.fmt_distance(km),
            compass_word(a.nearest_bearing_deg.unwrap_or(0.0))
        ));
    } else {
        parts.push("no echo in view".into());
    }
    if let (Some(dir), Some(speed)) = (a.motion_dir_deg, a.motion_speed_kmh) {
        parts.push(format!("moving {} at {}", compass_word(dir), units.fmt_wind(speed)));
    }
    match a.track {
        Track::AtLocation => parts.push("precipitation at your location now".into()),
        Track::Likely => {
            if let Some(eta) = a.precip_eta_min {
                parts.push(format!("likely to reach you in about {:.0} min", eta));
            }
        }
        Track::Possible => {
            if let Some(eta) = a.precip_eta_min {
                parts.push(format!("may reach you in about {:.0} min", eta));
            }
        }
        _ => {}
    }
    parts.join(" · ")
}

/// Build the visible radar lines (half-block cells with true colour).
pub fn radar_lines(
    app: &App,
    frame: &radar::SampledFrame,
    avail_w: usize,
    avail_h: usize,
    loc_lat: f64,
    loc_lon: f64,
) -> Vec<Line<'static>> {
    let cols = frame.cols;
    let rows = frame.rows;
    let w = avail_w.min(cols);
    let h = avail_h.min(rows);
    let x0 = (cols.saturating_sub(w)) / 2;
    let y0 = (rows.saturating_sub(h)) / 2;
    let marker = radar::location_cell(&frame.view, cols, rows, loc_lat, loc_lon);
    let marker_style = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let mut lines = Vec::with_capacity(h);
    for sr in 0..h {
        let row = y0 + sr;
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(w);
        for sc in 0..w {
            let col = x0 + sc;
            if marker == Some((col, row)) {
                spans.push(Span::styled("●", marker_style));
                continue;
            }
            let top = frame.segs[(row * 2) * cols + col];
            let bottom = frame.segs[(row * 2 + 1) * cols + col];
            let span = match (top, bottom) {
                (Some(t), Some(b)) => Span::styled("▀", Style::default().fg(rgb(t)).bg(rgb(b))),
                (Some(t), None) => Span::styled("▀", Style::default().fg(rgb(t))),
                (None, Some(b)) => Span::styled("▄", Style::default().fg(rgb(b))),
                (None, None) => Span::raw(" "),
            };
            spans.push(span);
        }
        let _ = &app;
        lines.push(Line::from(spans));
    }
    lines
}

// ---------- Briefing ----------

fn draw_briefing(f: &mut Frame, app: &App, area: Rect) {
    let b = block("Built-in intelligence");
    let inner = b.inner(area);
    f.render_widget(b, area);
    let Some(data) = &app.data else {
        let msg = match &app.load_state {
            LoadState::Error(e) => format!("Weather data unavailable: {e}"),
            _ => format!("Loading weather… {}", spinner(app)),
        };
        f.render_widget(Paragraph::new(msg).style(Style::default().fg(Color::Yellow)), inner);
        return;
    };
    let br = &data.briefing;
    let model_note = if app.intel.has_model() {
        match app.intel.model_name() {
            Some(m) if app.model_waiting => format!(" · asking model {m}…"),
            Some(m) => format!(" · model configured: {m}"),
            None => String::new(),
        }
    } else {
        " · no model configured (rules only)".to_string()
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(format!("Source: {}{}", br.source.label(), model_note), dim())));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("NOW", title_style())));
    lines.push(Line::from(br.headline.clone()));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("NEXT 12 HOURS", title_style())));
    lines.push(Line::from(br.next12h.clone()));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("COMMUTE & TRAVEL", title_style())));
    lines.push(Line::from(br.commute.clone()));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("SEVERE WEATHER FLAGS", title_style())));
    if br.flags.is_empty() {
        lines.push(Line::from(Span::styled("No notable weather hazards in the next 24 hours.", Style::default().fg(Color::Green))));
    } else {
        for fl in &br.flags {
            lines.push(Line::from(vec![
                Span::styled(format!("[{}] ", fl.level.tag()), Style::default().fg(flag_color(fl.level)).add_modifier(Modifier::BOLD)),
                Span::styled(fl.title.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                Span::raw(format!(" — {}", fl.detail)),
            ]));
        }
    }
    if let Some(note) = &br.note {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(format!("Note: {note}"), Style::default().fg(Color::Yellow))));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("RADAR & MOTION", title_style())));
    lines.push(Line::from(br.radar_hint.clone()));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Tools (called under the hood): get_current · get_forecast · get_alerts · get_radar_summary · get_history · compute_trends",
        dim(),
    )));
    lines.push(Line::from(Span::styled(
        format!("Location: {} · generated {} local · units {}", app.active_location().label(), data.weather.current.time.format("%H:%M"), app.units().temp_unit()),
        dim(),
    )));
    let p = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }).scroll((app.briefing_scroll, 0));
    f.render_widget(p, inner);
}

// ---------- Alerts ----------

fn draw_alerts(f: &mut Frame, app: &App, area: Rect) {
    let b = block("Weather alerts");
    let inner = b.inner(area);
    f.render_widget(b, area);
    let Some(data) = &app.data else {
        f.render_widget(Paragraph::new(format!("Loading weather… {}", spinner(app))).style(Style::default().fg(Color::Yellow)), inner);
        return;
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    if data.alerts.is_empty() {
        lines.push(Line::from(Span::styled(
            format!("No active weather alerts for {}.", app.active_location().label()),
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
        if let Some(note) = &data.alerts_note {
            lines.push(Line::from(Span::styled(note.clone(), Style::default().fg(Color::Gray))));
        }
        if let Some(err) = &data.alerts_error {
            lines.push(Line::from(Span::styled(format!("Alert feed unavailable: {err}"), Style::default().fg(Color::Yellow))));
        }
        lines.push(Line::from(Span::styled(
            "Source: NWS (api.weather.gov) for US locations, ECCC GeoMet (api.weather.gc.ca) for Canadian locations.",
            dim(),
        )));
    } else {
        for a in &data.alerts {
            let color = severity_color(&a.severity);
            lines.push(Line::from(vec![
                Span::styled(format!("● {} ", a.event), Style::default().fg(color).add_modifier(Modifier::BOLD)),
                Span::styled(format!("[{} · {}]", a.source, a.severity), Style::default().fg(color)),
            ]));
            if !a.areas.is_empty() {
                lines.push(Line::from(Span::styled(format!("  Areas: {}", a.areas), Style::default().fg(Color::Gray))));
            }
            if !a.expires.is_empty() || !a.ends.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!("  Expires: {}   Ends: {}", if a.expires.is_empty() { "-" } else { &a.expires }, if a.ends.is_empty() { "-" } else { &a.ends }),
                    dim(),
                )));
            }
            lines.push(Line::from(""));
            for para in a.description.split('\n') {
                let para = para.trim();
                if !para.is_empty() {
                    lines.push(Line::from(para.to_string()));
                }
            }
            if !a.instruction.is_empty() {
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled("What to do:", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))));
                for para in a.instruction.split('\n') {
                    let para = para.trim();
                    if !para.is_empty() {
                        lines.push(Line::from(para.to_string()));
                    }
                }
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled("──────────────────────────────────────────────────────────", dim())));
            lines.push(Line::from(""));
        }
        if let Some(err) = &data.alerts_error {
            lines.push(Line::from(Span::styled(format!("Alert feed error on last refresh: {err} (showing earlier alerts)"), Style::default().fg(Color::Yellow))));
        }
    }
    let p = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }).scroll((app.alerts_scroll, 0));
    f.render_widget(p, inner);
}

// ---------- Help ----------

fn draw_help(f: &mut Frame, app: &App, area: Rect) {
    let b = block("Help");
    let inner = b.inner(area);
    f.render_widget(b, area);
    let key = |k: &str, d: &str| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!("  {:<14}", k), Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
            Span::raw(d.to_string()),
        ])
    };
    let h = |t: &str| -> Line<'static> { Line::from(Span::styled(t.to_string(), title_style())) };
    let lines = vec![
        h("Keys"),
        key("1 2 3 4 5", "Dashboard · Radar · Briefing · Alerts · Help (Tab also cycles)"),
        key("r", "Refresh weather, alerts and radar now"),
        key("l", "Saved locations: choose, add (a) by name, remove (x)"),
        key("n / p", "Next / previous saved location"),
        key("q / Ctrl-C", "Quit"),
        Line::from(""),
        h("Radar"),
        key("arrows/hjkl", "Pan the map by two cells"),
        key("+ / -", "Zoom in / out (each step halves the ground distance per cell)"),
        key("space", "Start / pause the frame loop"),
        key(", / .", "Step one frame back / forward (pauses the loop)"),
        key("c", "Recenter on the saved location"),
        key("Home / End", "Oldest / newest frame"),
        Line::from(""),
        h("Data sources (free, no API keys)"),
        Line::from("  Open-Meteo     forecast, hourly, daily, geocoding  (api.open-meteo.com)"),
        Line::from("  NWS            alerts for US locations            (api.weather.gov)"),
        Line::from("  ECCC GeoMet    alerts for Canadian locations      (api.weather.gc.ca)"),
        Line::from("  RainViewer     radar frame index and PNG tiles    (api.rainviewer.com)"),
        Line::from(""),
        h("Intelligence layer (under the hood)"),
        Line::from("  Tools: get_current, get_forecast, get_alerts, get_radar_summary, get_history, compute_trends."),
        Line::from("  The rule engine always runs: plain-language summary, commute guidance, hazards, radar hint."),
        Line::from("  Optional model: set [ai] model in config.toml (OpenAI-compatible URL, e.g. Ollama)."),
        Line::from("  With no model or a failing model, the rule-based result is shown."),
        Line::from(""),
        h("Units"),
        Line::from("  Auto: imperial for US locations, metric for Canada and elsewhere (°C, km/h, km, mm, cm, hPa)."),
        Line::from(format!("  Current location units: {} · config: {}", app.units().temp_unit(), app.config_path.display())),
        Line::from(""),
        h("Config & cache"),
        Line::from(format!("  Config: {}", app.config_path.display())),
        Line::from(format!("  Cache:  {}", crate::cache::Cache::default_dir().display())),
        Line::from("  Cache TTL: forecast 10 min, alerts 5 min, radar index 5 min; stale data is used when offline."),
    ];
    f.render_widget(Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }), inner);
}

// ---------- Location popup ----------

fn draw_location_popup(f: &mut Frame, app: &App, area: Rect) {
    let w = 56.min(area.width.saturating_sub(4));
    let items = app.config.locations.len();
    let h = ((items as u16) + 6).min(area.height.saturating_sub(2)).max(8);
    let rect = Rect::new(area.x + (area.width.saturating_sub(w)) / 2, area.y + (area.height.saturating_sub(h)) / 2, w, h);
    f.render_widget(Clear, rect);
    let title = if app.mode == InputMode::AddLocation { "Add location" } else { "Locations" };
    let b = Block::default().borders(Borders::ALL).border_style(Style::default().fg(Color::Cyan)).title(Span::styled(format!(" {title} "), title_style()));
    let inner = b.inner(rect);
    f.render_widget(b, rect);
    let mut lines: Vec<Line<'static>> = Vec::new();
    if app.mode == InputMode::AddLocation {
        lines.push(Line::from("Search for a place name (city, town):"));
        lines.push(Line::from(""));
        if app.add_busy {
            lines.push(Line::from(Span::styled(format!("{} searching…", spinner(app)), Style::default().fg(Color::Yellow))));
        } else {
            lines.push(Line::from(vec![
                Span::styled("> ", Style::default().fg(Color::Cyan)),
                Span::styled(app.add_query.clone(), Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                Span::styled("▏", Style::default().fg(Color::Cyan)),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled("Names come from the Open-Meteo geocoder.", dim())));
    } else {
        for (i, l) in app.config.locations.iter().enumerate() {
            let selected = i == app.picker_index;
            let marker = if i == app.loc_index { "●" } else { " " };
            let text = format!("{marker} {:<28} {:>7.2},{:<8.2} {}", l.label(), l.latitude, l.longitude, l.country_code);
            let style = if selected {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            lines.push(Line::from(Span::styled(format!(" {text}"), style)));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(" Enter select · a add by name · x remove · Esc cancel", dim())));
    }
    f.render_widget(Paragraph::new(Text::from(lines)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{Briefing, BriefSource, Flag};
    use crate::api::alerts::Alert;
    use crate::api::open_meteo::{parse_forecast, RawForecast};
    use crate::app::LocationData;
    use crate::config::Config;
    use crate::radar::{RadarView, SampledFrame};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn sample_weather() -> crate::api::open_meteo::WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 12_345).unwrap()
    }

    fn sample_alert() -> Alert {
        Alert {
            source: "ECCC".into(),
            event: "Snowfall Warning".into(),
            severity: "severe".into(),
            areas: "Winnipeg".into(),
            headline: "Snowfall - Winnipeg".into(),
            description: "Snowfall of 15 cm expected.".into(),
            instruction: "Be prepared to adjust your driving.".into(),
            expires: "2026-12-24T18:00:00Z".into(),
            ends: "2026-12-25T06:00:00Z".into(),
        }
    }

    fn sample_frame() -> SampledFrame {
        let view = RadarView::new(49.8951, -97.1384, 2);
        let cols = radar::GRID_COLS;
        let rows = radar::GRID_ROWS;
        let mut segs: Vec<Option<[u8; 4]>> = vec![None; cols * rows * 2];
        // A band of rain west of the location.
        for row in 0..rows {
            for col in 8..30 {
                segs[(row * 2) * cols + col] = Some([255, 210, 0, 255]);
                segs[(row * 2 + 1) * cols + col] = Some([255, 120, 0, 200]);
            }
        }
        SampledFrame {
            time: 1_798_109_400,
            is_forecast: false,
            cols,
            rows,
            segs,
            levels: Vec::new(),
            coarse: vec![0.0; radar::COARSE_W * radar::COARSE_H],
            cell_km: view.cell_km(),
            km_per_px: radar::km_per_px(view.center_lat, view.tile_zoom()),
            tile_z: view.tile_zoom(),
            view,
        }
    }

    fn test_app(tab: Tab, with_radar: bool) -> App {
        let mut cfg = Config::default();
        cfg.refresh_secs = 600;
        let intel = std::sync::Arc::new(crate::ai::Intelligence::with_backend(None));
        let mut app = App::new(std::path::PathBuf::from("test-config.toml"), cfg, intel);
        let weather = sample_weather();
        let alerts = vec![sample_alert()];
        app.radar.frames = if with_radar { vec![sample_frame(), sample_frame()] } else { Vec::new() };
        app.radar.index = 0;
        app.radar.ready = with_radar;
        app.radar.analysis = radar::analyze(&app.radar.frames, app.active_location().latitude, app.active_location().longitude);
        app.data = Some(LocationData {
            weather,
            alerts,
            alerts_note: None,
            alerts_error: None,
            alerts_checked: true,
            weather_stale: false,
            alerts_stale: false,
            briefing: Briefing {
                source: BriefSource::Rules,
                headline: "Now -12°C, feels like -19°C. Mainly clear.".into(),
                next12h: "Temperatures fall. No precipitation expected.".into(),
                commute: "Morning commute (07:00–09:00): dry roads, dress warm.".into(),
                flags: vec![Flag { level: FlagLevel::Watch, title: "Strong wind gusts".into(), detail: "Gusts up to 60 km/h.".into() }],
                radar_hint: "No precipitation on radar within 240 km of Winnipeg.".into(),
                generated_at: 0,
                note: None,
                crosscheck: Vec::new(),
            },
            source: crate::sources::SourceId::OpenMeteo.info(),
            all_sources: Vec::new(),
            source_errors: Vec::new(),
            crosscheck: crate::crosscheck::build_crosscheck(&[], None, 0),
        });
        app.load_state = LoadState::Ready;
        app.set_tab(tab);
        app.status.clear();
        app
    }

    fn render(app: &App, w: u16, h: u16) -> Vec<String> {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        let area = buf.area;
        let mut out = Vec::new();
        for y in 0..area.height {
            let mut s = String::new();
            for x in 0..area.width {
                if let Some(cell) = buf.cell((x, y)) {
                    s.push_str(cell.symbol());
                }
            }
            out.push(s);
        }
        out
    }

    fn joined(lines: &[String]) -> String {
        lines.join("\n")
    }

    #[test]
    fn dashboard_renders_weather_and_briefing() {
        let app = test_app(Tab::Dashboard, false);
        let text = joined(&render(&app, 110, 34));
        assert!(text.contains("Weather TUI"), "{text}");
        assert!(text.contains("Winnipeg, Manitoba"), "{text}");
        assert!(text.contains("Now"), "{text}");
        assert!(text.contains("-12°C"), "{text}");
        assert!(text.contains("Mainly clear"), "{text}");
        assert!(text.contains("Hourly forecast"), "{text}");
        assert!(text.contains("Daily forecast"), "{text}");
        assert!(text.contains("Snowfall Warning"), "{text}");
        assert!(text.contains("Commute"), "{text}");
        assert!(text.contains("rule-based"), "{text}");
        // Next hourly rows start at the current hour.
        assert!(text.contains("06:00"), "{text}");
    }

    #[test]
    fn dashboard_error_state_is_visible() {
        let mut app = test_app(Tab::Dashboard, false);
        app.data = None;
        app.load_state = LoadState::Error("network unreachable".into());
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Weather unavailable"), "{text}");
        assert!(text.contains("network unreachable"), "{text}");
        assert!(text.contains("Press r to retry"), "{text}");
    }

    #[test]
    fn dashboard_loading_state_is_visible() {
        let mut app = test_app(Tab::Dashboard, false);
        app.data = None;
        app.load_state = LoadState::Loading;
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Loading weather for Winnipeg"), "{text}");
    }

    #[test]
    fn radar_tab_draws_colored_cells_marker_and_info() {
        let app = test_app(Tab::Radar, true);
        let lines = render(&app, 110, 36);
        let text = joined(&lines);
        assert!(text.contains("Radar · Winnipeg, Manitoba"), "{text}");
        assert!(text.contains("Frame 1/2"), "{text}");
        assert!(text.contains("LOOP ON"), "{text}");
        assert!(text.contains("Zoom 2"), "{text}");
        assert!(text.contains("2.50 km per cell"), "{text}");
        assert!(text.contains("Legend"), "{text}");
        assert!(text.contains("No precipitation on radar"), "{text}");
        // The location marker is drawn somewhere in the grid.
        assert!(lines.iter().any(|l| l.contains('●')), "no location marker");
        // Half-block characters are used for radar pixels.
        assert!(lines.iter().any(|l| l.contains('▀')), "no radar pixels drawn");
    }

    #[test]
    fn radar_pixels_have_true_colour() {
        let app = test_app(Tab::Radar, true);
        let backend = TestBackend::new(110, 36);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let buf = terminal.backend().buffer();
        let mut colored = 0;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                if let Some(c) = buf.cell((x, y)) {
                    if matches!(c.fg, Color::Rgb(..)) {
                        colored += 1;
                    }
                }
            }
        }
        assert!(colored > 20, "expected true-colour radar cells, found {colored}");
    }

    #[test]
    fn radar_loading_and_error_states() {
        let mut app = test_app(Tab::Radar, false);
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Loading radar frames"), "{text}");
        app.radar.error = Some("RainViewer returned HTTP 503".into());
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Radar unavailable"), "{text}");
        assert!(text.contains("HTTP 503"), "{text}");
    }

    #[test]
    fn radar_lines_crop_centers_and_marks_location() {
        let app = test_app(Tab::Radar, true);
        let frame = &app.radar.frames[0];
        let lines = radar_lines(&app, frame, 40, 10, 49.8951, -97.1384);
        assert_eq!(lines.len(), 10);
        // Wide view: first line spans the full 40 columns (spans may be single cells).
        let width: usize = lines[0].spans.iter().map(|s| s.content.chars().count()).sum();
        assert_eq!(width, 40);
        // Marker is present.
        assert!(lines.iter().any(|l| l.spans.iter().any(|s| s.content == "●")));
    }

    #[test]
    fn briefing_tab_shows_all_sections() {
        let app = test_app(Tab::Briefing, true);
        let text = joined(&render(&app, 120, 40));
        assert!(text.contains("Built-in intelligence"), "{text}");
        assert!(text.contains("rule-based analysis"), "{text}");
        assert!(text.contains("NEXT 12 HOURS"), "{text}");
        assert!(text.contains("COMMUTE & TRAVEL"), "{text}");
        assert!(text.contains("SEVERE WEATHER FLAGS"), "{text}");
        assert!(text.contains("[WATCH]"), "{text}");
        assert!(text.contains("RADAR & MOTION"), "{text}");
        assert!(text.contains("get_radar_summary"), "{text}");
    }

    #[test]
    fn alerts_tab_lists_alert_details() {
        let app = test_app(Tab::Alerts, true);
        let text = joined(&render(&app, 120, 40));
        assert!(text.contains("Snowfall Warning"), "{text}");
        assert!(text.contains("ECCC · severe"), "{text}");
        assert!(text.contains("Snowfall of 15 cm expected."), "{text}");
        assert!(text.contains("What to do:"), "{text}");
    }

    #[test]
    fn alerts_tab_empty_state() {
        let mut app = test_app(Tab::Alerts, false);
        app.data.as_mut().unwrap().alerts.clear();
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("No active weather alerts for Winnipeg, Manitoba"), "{text}");
        assert!(text.contains("ECCC GeoMet"), "{text}");
    }

    #[test]
    fn help_tab_lists_keys_and_sources() {
        let app = test_app(Tab::Help, false);
        let text = joined(&render(&app, 120, 40));
        assert!(text.contains("Keys"), "{text}");
        assert!(text.contains("RainViewer"), "{text}");
        assert!(text.contains("Open-Meteo"), "{text}");
    }

    #[test]
    fn location_picker_popup_draws() {
        let mut app = test_app(Tab::Dashboard, false);
        app.mode = InputMode::LocationPicker;
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Locations"), "{text}");
        assert!(text.contains("Winnipeg, Manitoba"), "{text}");
        app.mode = InputMode::AddLocation;
        app.add_query = "Brand".into();
        let text = joined(&render(&app, 100, 30));
        assert!(text.contains("Add location"), "{text}");
        assert!(text.contains("Brand"), "{text}");
    }

    #[test]
    fn tiny_terminal_does_not_panic() {
        let app = test_app(Tab::Dashboard, true);
        let text = joined(&render(&app, 10, 4));
        assert!(text.contains("Terminal t"), "{text}");
        // Also make sure normal tabs survive a small but usable size.
        for tab in Tab::ALL {
            let app = test_app(tab, true);
            let _ = render(&app, 40, 12);
        }
    }

    #[test]
    fn imperial_header_units_for_us_location() {
        let mut app = test_app(Tab::Dashboard, false);
        app.config.locations[0].country_code = "US".into();
        app.config.locations[0].name = "New York".into();
        app.config.locations[0].region = "New York".into();
        app.config.locations[0].country = "United States".into();
        let text = joined(&render(&app, 110, 34));
        assert!(text.contains("New York, United States"), "{text}");
        assert!(text.contains("10°F"), "{text}"); // -12.3 C
        assert!(text.contains("Feels like -2°F"), "{text}"); // -18.7 C
        assert!(text.contains("mph"), "{text}");
    }
}
