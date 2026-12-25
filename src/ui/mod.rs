//! Tactical console drawing: boxed field-command panels, amber/green phosphor
//! theme, UTC + local clocks, flashing alert banner, radar scope with range
//! rings / bearing ticks / sweep, responsive wide and narrow layouts, overlays
//! (location picker, context menu, point forecast popup).
//!
//! The draw pass also builds the hit map (`App::hits`) used by mouse input.

use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::ai::rules::FlagLevel;
use crate::ai::BriefSource;
use crate::app::{App, InputMode, LoadState, Tab};
use crate::crosscheck::Confidence;
use crate::dropdown::{self, DropdownKind};
use crate::hits::{HitMap, HitTarget, PanelKind, RadarGeom};
use crate::radar::{self, level_label, Track, GRID_COLS, GRID_ROWS};
use crate::tactical;
use crate::theme::{self, Palette};
use crate::units::compass;
use crate::wmo;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const WIDE_TABS: [&str; 7] = [
    " 1:DASH ", " 2:RADAR ", " 3:INTEL ", " 4:ALERT ", " 5:HELP ", " 6:OUTLK ", " 7:SRC   ",
];
const NARROW_TABS: [&str; 7] = ["1:DSH ", "2:RDR ", "3:INT ", "4:ALT ", "5:HLP ", "6:OUT ", "7:SRC "];

fn spinner(app: &App) -> &'static str {
    SPINNER[app.spinner % SPINNER.len()]
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn pad_line(s: &str, width: usize) -> String {
    let mut out = truncate_chars(s, width);
    let len = out.chars().count();
    if len < width {
        out.push_str(&" ".repeat(width - len));
    }
    out
}

fn txt(s: impl Into<String>, style: Style) -> Span<'static> {
    Span::styled(s.into(), style)
}

/// Severity colour for alert badges: extreme/emergency red banner, severe red text,
/// moderate cyan, minor plain.
fn severity_style(sev: &str, pal: &Palette) -> Style {
    match sev.to_ascii_lowercase().as_str() {
        "extreme" | "emergency" => pal.alert(),
        "severe" => pal.warn_s(),
        "moderate" => pal.accent_s(),
        _ => pal.bright_s(),
    }
}

fn conf_style(c: Confidence, pal: &Palette) -> Style {
    match c {
        Confidence::High => pal.ok_s(),
        Confidence::Medium => pal.base().add_modifier(Modifier::BOLD),
        Confidence::Low => pal.warn_s(),
    }
}

fn flag_style(level: FlagLevel, pal: &Palette) -> Style {
    match level {
        FlagLevel::Warning => pal.warn_s(),
        FlagLevel::Watch => pal.bright_s(),
        FlagLevel::Info => pal.accent_s(),
    }
}

/// Pair a left and a right span group on one line of the given width.
fn two_cols(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: u16, pal: &Palette) -> Line<'static> {
    let l: usize = left.iter().map(|s| s.content.chars().count()).sum();
    let r: usize = right.iter().map(|s| s.content.chars().count()).sum();
    let mut spans = left;
    let w = width as usize;
    if l + r < w {
        spans.push(txt(" ".repeat(w - l - r), pal.base()));
        spans.extend(right);
    } else if l + r == w {
        spans.extend(right);
    }
    Line::from(spans)
}

/// Draw a boxed frame and register its panel hit target. Returns the inner rect.
fn boxed(
    f: &mut Frame,
    area: Rect,
    title: Option<&str>,
    pal: &Palette,
    focused: bool,
    hits: &mut HitMap,
    kind: PanelKind,
) -> Rect {
    if area.width == 0 || area.height == 0 {
        return Rect::new(area.x, area.y, 0, 0);
    }
    hits.add(area, HitTarget::Panel(kind));
    if area.width < 4 || area.height < 2 {
        // Too small for a border: just paint the background so the layout stays clean.
        f.render_widget(Block::default().style(pal.base()), area);
        return Rect::new(area.x, area.y, 0, 0);
    }
    let mut b = Block::default().borders(Borders::ALL).border_style(pal.border(focused));
    if let Some(t) = title {
        if !t.is_empty() {
            let tt = truncate_chars(t, (area.width as usize).saturating_sub(8).max(4));
            let style = if focused { pal.bright_s() } else { pal.base().add_modifier(Modifier::BOLD) };
            b = b.title(Line::from(vec![txt(format!("┤ {tt} ├"), style)]));
        }
    }
    let inner = b.inner(area);
    f.render_widget(b, area);
    inner
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// Empty half of an echo cell: near-black so the echo pops.
const EMPTY_HALF: Color = Color::Rgb(6, 10, 16);

/// Display colour of an echo half-block (matches the legend swatches).
fn echo_color_c(level: u8, kind: u8) -> Color {
    let c = radar::echo_color(level, kind);
    Color::Rgb(c[0], c[1], c[2])
}

/// Dim map underlay colours: readable but well below echo brightness.
fn map_style_c(kind: crate::mapdata::MapKind, pal: &Palette) -> Style {
    use crate::mapdata::MapKind;
    match kind {
        MapKind::Relief => Style::default().fg(Color::Rgb(74, 90, 76)).bg(pal.black),
        MapKind::Road => Style::default().fg(Color::Rgb(124, 98, 58)).bg(pal.black),
        MapKind::Water => Style::default().fg(Color::Rgb(72, 132, 170)).bg(Color::Rgb(2, 22, 38)),
        MapKind::Coast => Style::default().fg(Color::Rgb(72, 152, 192)).bg(pal.black),
        MapKind::Admin1 => Style::default().fg(Color::Rgb(96, 84, 58)).bg(pal.black),
        MapKind::Border => Style::default().fg(Color::Rgb(158, 124, 70)).bg(pal.black),
        MapKind::City => Style::default().fg(Color::Rgb(190, 155, 90)).bg(pal.black),
    }
}

const CITY_MARK_COLOR: Color = Color::Rgb(208, 172, 102);
const CITY_LABEL_COLOR: Color = Color::Rgb(150, 125, 80);

fn nice_ring_km(span_km: f64) -> f64 {
    let raw = span_km / 4.0;
    if raw >= 100.0 {
        (raw / 50.0).round().max(1.0) * 50.0
    } else if raw >= 20.0 {
        (raw / 10.0).round().max(1.0) * 10.0
    } else if raw >= 5.0 {
        (raw / 5.0).round().max(1.0) * 5.0
    } else {
        1.0
    }
}

fn sweep_char(deg: f64) -> char {
    let d = (((deg + 22.5) / 45.0).floor() as i32).rem_euclid(8);
    match d {
        0 | 4 => '│',
        1 | 5 => '╱',
        2 | 6 => '─',
        _ => '╲',
    }
}

/// Entry point: draw the whole screen and record the hit map for mouse input.
pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let pal = theme::palette(app.config.theme);
    let mut hits = HitMap::new();
    let mut geom: Option<RadarGeom> = None;

    // Paint the screen background first.
    f.render_widget(Block::default().style(pal.base()), area);

    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new(Line::from(Span::styled("TERMINAL TOO SMALL — RESIZE", pal.warn_s())))
            .style(pal.base())
            .alignment(Alignment::Center);
        f.render_widget(Clear, area);
        f.render_widget(msg, area);
        app.hits = hits;
        return;
    }

    let wide_header = area.width >= 100;
    let header_h: u16 = if wide_header { 4 } else { 5 };
    let controls_h: u16 = if area.height >= 12 { 1 } else { 0 };
    let banner_h: u16 = if banner_active(app) { 1 } else { 0 };
    let chunks = Layout::vertical([
        Constraint::Length(header_h),
        Constraint::Length(banner_h),
        Constraint::Length(controls_h),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(area);

    draw_header(f, app, chunks[0], &pal, &mut hits);
    if banner_h > 0 {
        draw_banner(f, app, chunks[1], &pal, &mut hits);
    }
    if controls_h > 0 {
        draw_controls(f, app, chunks[2], &pal, &mut hits);
    }
    if app.tab == Tab::Radar {
        app.ensure_map_layer();
    }
    match app.tab {
        Tab::Dashboard => draw_dashboard(f, app, chunks[3], &pal, &mut hits),
        Tab::Radar => geom = draw_radar(f, app, chunks[3], &pal, &mut hits),
        Tab::Briefing => draw_briefing(f, app, chunks[3], &pal, &mut hits),
        Tab::Alerts => draw_alerts(f, app, chunks[3], &pal, &mut hits),
        Tab::Help => draw_help(f, app, chunks[3], &pal, &mut hits),
        Tab::Outlook => draw_outlook(f, app, chunks[3], &pal, &mut hits),
        Tab::Sources => draw_sources_full(f, app, chunks[3], &pal, &mut hits),
    }
    draw_footer(f, app, chunks[4], &pal, &mut hits);

    // Overlays: location picker / input box, point forecast popup, context menu (last = topmost).
    match app.mode {
        InputMode::LocationPicker => draw_locations(f, app, area, &pal, &mut hits),
        InputMode::AddLocation | InputMode::RenameLocation(_) | InputMode::ExportFolder => {
            draw_input(f, app, area, &pal, &mut hits)
        }
        InputMode::Normal => {}
    }
    if app.point.is_some() {
        draw_point(f, app, area, &pal, &mut hits);
    }
    if app.watch_open {
        draw_watch(f, app, area, &pal, &mut hits);
    }
    if app.dropdown.is_some() && app.mode == InputMode::Normal {
        draw_dropdown(f, app, area, &pal, &mut hits);
    }
    if app.menu.is_some() {
        draw_menu(f, app, area, &pal, &mut hits);
    }

    app.hits = hits;
    app.radar_geom = geom;
}

// ---------- Header / banner / footer ----------

fn draw_header(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let inner = boxed(f, area, None, pal, false, hits, PanelKind::Header);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let loc = app.active_location();
    let station = tactical::station_id(loc);
    let grid = tactical::maidenhead(loc.latitude, loc.longitude);
    let utc = tactical::fmt_utc_clock(app.now_unix);
    let local = tactical::fmt_local_clock(app.now_unix, &loc.timezone);
    let tz = tactical::tz_label(&loc.timezone, app.now_unix);
    let wide = area.width >= 100;
    let theme_name = match app.config.theme {
        crate::config::ThemeSetting::Amber => "AMBER",
        crate::config::ThemeSetting::Green => "GREEN",
    };

    let loc_text = truncate_chars(&loc.name.to_uppercase(), 18);
    let row0 = inner.y;
    let row1 = inner.y + 1;
    let row2 = inner.y + 2;

    if wide {
        let left = vec![
            txt("NORAD//WX FIELD CONSOLE", pal.bright_s()),
            txt(" │ STN ", pal.dim_s()),
            txt(station.clone(), pal.accent_s()),
            txt(" │ GRID ", pal.dim_s()),
            txt(grid, pal.accent_s()),
            txt(" │ LOC ", pal.dim_s()),
            txt(loc_text.clone(), pal.bright_s()),
        ];
        let prefix_len: usize = 23 + 7 + station.chars().count() + 8 + 6 + 7;
        let right = vec![
            txt("UTC ", pal.dim_s()),
            txt(utc, pal.bright_s()),
            txt("  LOCAL ", pal.dim_s()),
            txt(local, pal.bright_s()),
            txt(format!(" {tz}"), pal.dim_s()),
        ];
        f.render_widget(
            Paragraph::new(two_cols(left, right, inner.width, pal)).style(pal.base()),
            Rect::new(inner.x, row0, inner.width, 1),
        );
        // Clickable location name in the header.
        let lx = inner.x + (prefix_len as u16).min(inner.width.saturating_sub(1));
        let lw = (loc_text.chars().count() as u16).min(inner.width.saturating_sub(prefix_len as u16));
        hits.add(Rect::new(lx, row0, lw, 1), HitTarget::Panel(PanelKind::Locations));
    } else {
        let left = vec![txt("NORAD//WX FIELD CONSOLE", pal.bright_s())];
        let right = vec![txt("UTC ", pal.dim_s()), txt(utc, pal.bright_s())];
        f.render_widget(
            Paragraph::new(two_cols(left, right, inner.width, pal)).style(pal.base()),
            Rect::new(inner.x, row0, inner.width, 1),
        );
        if inner.height >= 3 {
            let left = vec![
                txt("STN ", pal.dim_s()),
                txt(station.clone(), pal.accent_s()),
                txt(" GRID ", pal.dim_s()),
                txt(grid, pal.accent_s()),
                txt(" LOC ", pal.dim_s()),
                txt(loc_text.clone(), pal.bright_s()),
            ];
            let right = vec![txt(local, pal.bright_s()), txt(format!(" {tz}"), pal.dim_s())];
            let prefix_len: usize = 4 + station.chars().count() + 6 + 6 + 5;
            f.render_widget(
                Paragraph::new(two_cols(left, right, inner.width, pal)).style(pal.base()),
                Rect::new(inner.x, row2, inner.width, 1),
            );
            let lx = inner.x + (prefix_len as u16).min(inner.width.saturating_sub(1));
            let lw = (loc_text.chars().count() as u16).min(inner.width.saturating_sub(prefix_len as u16));
            hits.add(Rect::new(lx, row2, lw, 1), HitTarget::Panel(PanelKind::Locations));
        }
    }

    // Tab bar on the second inner row.
    let labels = if wide { WIDE_TABS } else { NARROW_TABS };
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cursor = inner.x;
    for (i, tab) in Tab::ALL.iter().enumerate() {
        let label = labels[i];
        let style = if app.tab == *tab {
            pal.sel()
        } else if app.hover == Some(HitTarget::Tab(*tab)) {
            pal.hover()
        } else {
            pal.base()
        };
        let width = label.chars().count() as u16;
        let visible = width.min(inner.x.saturating_add(inner.width).saturating_sub(cursor));
        if visible > 0 {
            hits.add(Rect::new(cursor, row1, visible, 1), HitTarget::Tab(*tab));
        }
        spans.push(txt(label, style));
        cursor = cursor.saturating_add(width);
    }
    let line = if wide {
        let right = vec![
            txt(format!("THEME {theme_name}"), pal.dim_s()),
            txt(" · SWEEP ", pal.dim_s()),
            txt(if app.config.sweep { "ON" } else { "OFF" }, pal.base()),
            txt(" · LOOP ", pal.dim_s()),
            txt(if app.radar.playing { "ON" } else { "OFF" }, pal.base()),
            txt(format!(" · v{} ", env!("CARGO_PKG_VERSION")), pal.dim_s()),
        ];
        two_cols(spans, right, inner.width, pal)
    } else {
        Line::from(spans)
    };
    f.render_widget(Paragraph::new(line).style(pal.base()), Rect::new(inner.x, row1, inner.width, 1));
}

/// The banner only takes a row when there is an official alert or a watch hit.
fn banner_active(app: &App) -> bool {
    !app.triggers.is_empty() || app.data.as_ref().map(|d| !d.alerts.is_empty()).unwrap_or(false)
}

fn draw_banner(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if area.height == 0 {
        return;
    }
    hits.add(area, HitTarget::Panel(PanelKind::Banner));
    let alert = app.data.as_ref().and_then(|d| d.alerts.first());
    match alert {
        Some(a) => {
            let flash = app.spinner % 2 == 0;
            let style = if flash { pal.alert() } else { pal.alert_dim() };
            let more = app.data.as_ref().map(|d| d.alerts.len().saturating_sub(1)).unwrap_or(0)
                + app.triggers.len();
            let mut text = format!(
                " !! {} // {} // {} // EXP {} // SRC {} ",
                a.severity.to_uppercase(),
                a.event.to_uppercase(),
                a.areas.to_uppercase(),
                truncate_chars(&a.expires, 16),
                a.source.to_uppercase()
            );
            if more > 0 {
                text.push_str(&format!("(+{more} MORE) "));
            }
            let text = pad_line(&text, area.width as usize);
            f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(style), area);
        }
        None => {
            // No official alert: show the first personal watch hit in the banner.
            let t = &app.triggers[0];
            let flash = app.spinner % 2 == 0;
            let style = if flash { pal.alert() } else { pal.alert_dim() };
            let more = app.triggers.len().saturating_sub(1);
            let mut text = format!(" !! MY WATCH // {} // {} ", t.title, t.detail.to_uppercase());
            if more > 0 {
                text.push_str(&format!("(+{more} MORE) "));
            }
            let text = pad_line(&text, area.width as usize);
            f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(style), area);
        }
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if area.height == 0 {
        return;
    }
    hits.add(area, HitTarget::Panel(PanelKind::Status));
    let hints = match app.tab {
        Tab::Dashboard => "1-7/TAB · pickers S U M Y G F E I · W watches · X export · ↑↓ hourly · R refresh · T theme · Q quit · R-click menu",
        Tab::Radar => "1-7/TAB · click timeline frame · click pin · drag pan · wheel zoom · SPACE loop · , . frames · +/- zoom · C center · Q quit",
        Tab::Briefing => "1-7/TAB sections · ↑↓/wheel scroll · R-click copy · R refresh · L locations · Q quit",
        Tab::Alerts => "1-7/TAB sections · Enter expand · ↑↓/wheel scroll · R-click menu · R refresh · L locations · Q quit",
        Tab::Help => "1-7/TAB sections · ↑↓/wheel scroll · W watch rules · X export · R refresh · Q quit",
        Tab::Outlook => "1-7/TAB sections · ↑↓/wheel scroll · W watch rules · X export · R refresh · R-click copy · Q quit",
        Tab::Sources => "1-7/TAB sections · ↑↓/wheel scroll · X export · R refresh · R-click copy · Q quit",
    };
    let left = if app.status.is_empty() {
        vec![txt(format!(" {hints}"), pal.dim_s())]
    } else {
        vec![txt(" ▸ ", pal.accent_s()), txt(app.status.clone(), pal.bright_s())]
    };
    let (src_tag, conf, score) = match &app.data {
        Some(d) => (d.source.tag(), d.crosscheck.confidence, d.crosscheck.score),
        None => ("--".to_string(), Confidence::Low, 0),
    };
    let right = vec![
        txt(format!("SRC {src_tag}  XCHK "), pal.dim_s()),
        txt(format!("{} {score}", conf.label()), conf_style(conf, pal)),
        txt("  RAD ", pal.dim_s()),
        txt(app.radar.source.map(|s| s.short).unwrap_or("--"), pal.base()),
        txt(if app.radar.playing { "  LOOP ON " } else { "  LOOP OFF " }, pal.dim_s()),
    ];
    f.render_widget(Paragraph::new(two_cols(left, right, area.width, pal)).style(pal.base()), area);
}

// ---------- Shared state screen ----------

fn draw_state(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let (title, msg) = match &app.load_state {
        LoadState::Loading => (
            "ACQUIRING DATA",
            format!("Loading weather for {}… {}", app.active_location().name, spinner(app)),
        ),
        LoadState::Error(e) => (
            "SIGNAL LOST",
            format!("Weather unavailable: {e}\nPress r to retry · right-click for the console menu"),
        ),
        LoadState::Ready => ("STANDBY", "No data loaded".into()),
    };
    let inner = boxed(f, area, Some(title), pal, true, hits, PanelKind::General);
    let para = Paragraph::new(Line::from(Span::styled(msg, pal.bright_s())))
        .style(pal.base())
        .wrap(Wrap { trim: true })
        .alignment(Alignment::Center);
    f.render_widget(para, inner);
}

// ---------- Dashboard ----------

fn draw_dashboard(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if app.data.is_none() {
        draw_state(f, app, area, pal, hits);
        return;
    }
    let w = area.width;
    if w >= 112 {
        let cols = Layout::horizontal([Constraint::Percentage(46), Constraint::Percentage(54)]).split(area);
        let left = Layout::vertical([Constraint::Length(10), Constraint::Min(6)]).split(cols[0]);
        draw_current(f, app, left[0], pal, hits);
        draw_hourly(f, app, left[1], pal, hits);
        let right = Layout::vertical([
            Constraint::Length(9),
            Constraint::Length(4),
            Constraint::Min(5),
            Constraint::Length(6),
        ])
        .split(cols[1]);
        draw_daily(f, app, right[0], pal, hits);
        draw_alerts_strip(f, app, right[1], pal, hits);
        draw_intel(f, app, right[2], pal, hits);
        draw_sources(f, app, right[3], pal, hits);
    } else if w >= 80 {
        if area.height >= 28 {
            let rows = Layout::vertical([
                Constraint::Length(9),
                Constraint::Min(6),
                Constraint::Min(5),
                Constraint::Length(4),
            ])
            .split(area);
            draw_current(f, app, rows[0], pal, hits);
            draw_hourly(f, app, rows[1], pal, hits);
            draw_daily(f, app, rows[2], pal, hits);
            draw_intel(f, app, rows[3], pal, hits);
        } else {
            let rows = Layout::vertical([Constraint::Length(8), Constraint::Min(4), Constraint::Min(3)]).split(area);
            draw_current(f, app, rows[0], pal, hits);
            draw_hourly(f, app, rows[1], pal, hits);
            draw_daily(f, app, rows[2], pal, hits);
        }
    } else if area.height >= 14 {
        let rows = Layout::vertical([Constraint::Length(7), Constraint::Min(3), Constraint::Min(3)]).split(area);
        draw_current(f, app, rows[0], pal, hits);
        draw_hourly(f, app, rows[1], pal, hits);
        draw_daily(f, app, rows[2], pal, hits);
    } else {
        // Very small terminal: one compact current-conditions panel.
        draw_current(f, app, area, pal, hits);
    }
}

fn draw_current(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let u = app.units();
    let c = &d.weather.current;
    let title = format!("CURRENT [{}]", d.source.tag());
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::Current);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        txt(format!("{} ", wmo::glyph(c.code, c.is_day)), pal.bright_s()),
        txt(format!("{:<7}", u.fmt_temp(c.temp_c)), pal.bright_s()),
        txt(wmo::describe(c.code).to_uppercase(), pal.bright_s()),
        txt(format!("  FEELS {}", u.fmt_temp(c.feels_c)), pal.base()),
    ]));
    lines.push(Line::from(vec![
        txt("WIND ", pal.dim_s()),
        txt(
            format!(
                "{} {:.0}° {}",
                compass(c.wind_dir_deg),
                c.wind_dir_deg,
                u.fmt_wind(c.wind_kmh)
            ),
            pal.base(),
        ),
        txt("  GUST ", pal.dim_s()),
        txt(c.gust_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into()), pal.base()),
        txt("  HUM ", pal.dim_s()),
        txt(c.humidity.map(|h| format!("{h:.0}%")).unwrap_or_else(|| "-".into()), pal.base()),
    ]));
    let loc = app.active_location();
    let trend = app.history.trend(&loc.key());
    let (pdir, pdelta) = crate::outlook::pressure_trend(trend.as_ref());
    let arrow = match pdir {
        "rising" => "▲",
        "falling" => "▼",
        _ => "▬",
    };
    let pres_txt = match c.pressure_hpa {
        Some(p) => format!(
            "{}{}",
            u.fmt_pressure(p),
            pdelta.map(|d| format!(" {arrow}{d:+.1}")).unwrap_or_default()
        ),
        None => "-".into(),
    };
    let dew = c.humidity.and_then(|h| crate::outlook::dew_point_c(c.temp_c, h));
    lines.push(Line::from(vec![
        txt("DEW ", pal.dim_s()),
        txt(dew.map(|v| u.fmt_temp(v)).unwrap_or_else(|| "-".into()), pal.base()),
        txt("  PRES ", pal.dim_s()),
        txt(pres_txt, pal.base()),
        txt("  CLOUD ", pal.dim_s()),
        txt(c.cloud_pct.map(|v| format!("{v:.0}%")).unwrap_or_else(|| "-".into()), pal.base()),
        txt("  PRECIP ", pal.dim_s()),
        txt(u.fmt_precip(c.precip_mm), pal.base()),
    ]));
    let rich = app.extras_weather().unwrap_or(&d.weather);
    let vis = crate::outlook::visibility_m(rich);
    let uv = crate::outlook::uv_now(rich);
    let mut line4: Vec<Span<'static>> = vec![
        txt("VIS ", pal.dim_s()),
        txt(vis.map(|v| u.fmt_visibility(v)).unwrap_or_else(|| "-".into()), pal.base()),
        txt("  UV ", pal.dim_s()),
        txt(
            uv.map(|v| format!("{v:.1} {}", crate::outlook::uv_label(v))).unwrap_or_else(|| "-".into()),
            pal.base(),
        ),
        txt("  AQHI ", pal.dim_s()),
    ];
    if let Some(a) = &app.aqhi {
        let (band, _) = crate::outlook::aqhi_category(a.value);
        line4.push(txt(format!("{:.1} {band}", a.value), pal.base()));
        line4.push(txt(format!(" · {}", truncate_chars(&a.station, 18)), pal.dim_s()));
    } else if loc.country_code.eq_ignore_ascii_case("CA") {
        line4.push(txt("-", pal.dim_s()));
    } else {
        line4.push(txt("n/a", pal.dim_s()));
    }
    lines.push(Line::from(line4));
    if let Some(t) = d.weather.today() {
        let (_, moon, glyph) = crate::outlook::moon_phase(t.date);
        let sun = format!(
            "SUN ↑{} ↓{} ",
            crate::outlook::hhmm(&t.sunrise),
            crate::outlook::hhmm(&t.sunset)
        );
        lines.push(Line::from(vec![
            txt(sun, pal.dim_s()),
            txt(format!("DAY {}", crate::outlook::day_length_text(t)), pal.base()),
            txt("  MOON ", pal.dim_s()),
            txt(format!("{glyph} {moon}"), pal.base()),
        ]));
    }
    // Source chain: every source that answered, with tier badges, plus failures.
    let mut chain: Vec<Span<'static>> = vec![txt("CHAIN ", pal.dim_s())];
    for s in &d.all_sources {
        let mark = if s.stale { "~" } else { "✓" };
        let st = if s.stale { pal.warn_s() } else { pal.ok_s() };
        chain.push(txt(format!("{mark} {}  ", s.source.tag()), st));
    }
    for (s, _) in &d.source_errors {
        chain.push(txt(format!("✗ {}  ", s.tag()), pal.warn_s()));
    }
    if let Some(p) = d.crosscheck.preferred {
        chain.push(txt(format!("PREF {}", p.tag()), pal.accent_s()));
    }
    lines.push(Line::from(chain));
    // Freshness: always show the last good update time; warn when cached.
    let upd = d.weather.unix_to_local(d.weather.fetched_at);
    if d.weather_stale {
        lines.push(Line::from(vec![
            txt("CACHED ", pal.warn_s()),
            txt(
                format!("last good data {} {} LCL — network dropped", upd.format("%Y-%m-%d"), upd.format("%H:%M")),
                pal.warn_s(),
            ),
        ]));
    } else {
        lines.push(Line::from(vec![
            txt("UPD ", pal.dim_s()),
            txt(format!("{} LCL", upd.format("%H:%M")), pal.base()),
            txt("  OBS ", pal.dim_s()),
            txt(format!("{} LCL", c.time.format("%H:%M")), pal.base()),
        ]));
    }
    let para = Paragraph::new(Text::from(lines)).style(pal.base());
    f.render_widget(para, inner);
}

fn draw_hourly(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let u = app.units();
    let hours = d.weather.next_hours(24);
    let sel_txt = hours
        .get(app.selected_hour)
        .map(|h| format!(" · SEL {}", h.time.format("%H:%M")))
        .unwrap_or_default();
    let title = format!("HOURLY 12H [{}]{sel_txt}", d.source.tag());
    let focused = matches!(app.hover, Some(HitTarget::Hour(_)));
    let inner = boxed(f, area, Some(&title), pal, focused, hits, PanelKind::Hourly);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if inner.height >= 1 {
        let head = format!(
            "{:<5} {:<2} {:>6} {:>6} {:>3} {:<10} {:<12}",
            "TIME", "WX", "TEMP", "FEELS", "P%", "PRECIP", "WIND"
        );
        f.render_widget(
            Paragraph::new(Line::from(txt(truncate_chars(&head, inner.width as usize), pal.dim_s()))).style(pal.base()),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
    }
    let vis = inner.height.saturating_sub(1) as usize;
    let scroll = app.hourly_scroll.min(hours.len().saturating_sub(1));
    for r in 0..vis {
        let idx = scroll + r;
        let Some(h) = hours.get(idx) else { break };
        let y = inner.y + 1 + r as u16;
        let precip = if h.snow_cm >= 0.05 {
            u.fmt_snow(h.snow_cm)
        } else if h.rain_mm >= 0.05 {
            u.fmt_precip(h.rain_mm)
        } else {
            "-".into()
        };
        let prob = h.precip_prob.map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into());
        let text = format!(
            "{:<5} {:<2} {:>6} {:>6} {:>3} {:<10} {:<12}",
            h.time.format("%H:%M"),
            wmo::glyph(h.code, true),
            u.fmt_temp_short(h.temp_c),
            u.fmt_temp_short(h.feels_c),
            prob,
            precip,
            format!("{} {}", compass(h.wind_dir_deg), u.fmt_wind(h.wind_kmh)),
        );
        let style = if idx == app.selected_hour {
            pal.sel()
        } else if app.hover == Some(HitTarget::Hour(idx)) {
            pal.hover()
        } else {
            pal.base()
        };
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(pad_line(&text, inner.width as usize), style))).style(pal.base()),
            row,
        );
        hits.add(row, HitTarget::Hour(idx));
    }
}

fn draw_daily(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let u = app.units();
    let days = d.weather.upcoming_days();
    let title = format!("DAILY [{}]", d.source.tag());
    let focused = matches!(app.hover, Some(HitTarget::Day(_)));
    let inner = boxed(f, area, Some(&title), pal, focused, hits, PanelKind::Daily);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if inner.height >= 1 {
        let head = format!("{:<6} {:<2} {:>6} {:>6} {:>3} {:<9} {:<8}", "DAY", "WX", "HIGH", "LOW", "P%", "SNOW", "RAIN");
        f.render_widget(
            Paragraph::new(Line::from(txt(truncate_chars(&head, inner.width as usize), pal.dim_s()))).style(pal.base()),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
    }
    let vis = inner.height.saturating_sub(1) as usize;
    for (i, day) in days.iter().take(vis).enumerate() {
        let y = inner.y + 1 + i as u16;
        let name: String = match i {
            0 => "TODAY".into(),
            1 => "TMRW".into(),
            _ => day.date.format("%a %d").to_string().to_uppercase(),
        };
        let text = format!(
            "{:<6} {:<2} {:>6} {:>6} {:>3}% {:<9} {:<8}",
            name,
            wmo::glyph(day.code, true),
            u.fmt_temp_short(day.tmax_c),
            u.fmt_temp_short(day.tmin_c),
            day.precip_prob_max.unwrap_or(0.0).round(),
            u.fmt_snow(day.snow_sum_cm),
            u.fmt_precip(day.rain_sum_mm),
        );
        let style = if i == app.selected_day {
            pal.sel()
        } else if app.hover == Some(HitTarget::Day(i)) {
            pal.hover()
        } else {
            pal.base()
        };
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(pad_line(&text, inner.width as usize), style))).style(pal.base()),
            row,
        );
        hits.add(row, HitTarget::Day(i));
    }
}

fn draw_alerts_strip(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let title = format!("ALERTS [{}]", d.alerts.len());
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::AlertsStrip);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if d.alerts.is_empty() && app.triggers.is_empty() {
        let mut lines = vec![Line::from(txt("No active alerts", pal.base()))];
        if let Some(n) = &d.alerts_note {
            lines.push(Line::from(txt(truncate_chars(n, inner.width as usize), pal.dim_s())));
        }
        f.render_widget(Paragraph::new(Text::from(lines)).style(pal.base()), inner);
        return;
    }
    let mut row_i = 0usize;
    for (i, a) in d.alerts.iter().take(inner.height as usize).enumerate() {
        let y = inner.y + i as u16;
        let style = if app.hover == Some(HitTarget::AlertRow(i)) {
            pal.hover()
        } else if app.selected_alert == Some(i) {
            pal.sel()
        } else {
            pal.base()
        };
        let line = Line::from(vec![
            txt(format!("[{}] ", a.severity.to_uppercase()), pal.warn_s()),
            txt(a.event.clone(), style),
            txt(format!(" · {}", a.areas), pal.dim_s()),
        ]);
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(Paragraph::new(line).style(pal.base()), row);
        hits.add(row, HitTarget::AlertRow(i));
        row_i = i + 1;
    }
    for t in &app.triggers {
        if row_i >= inner.height as usize {
            break;
        }
        let y = inner.y + row_i as u16;
        let line = Line::from(vec![
            txt("[WATCH] ", pal.warn_s()),
            txt(t.title.clone(), pal.base()),
            txt(format!(" · {}", truncate_chars(&t.detail, inner.width.saturating_sub(28) as usize)), pal.dim_s()),
        ]);
        f.render_widget(Paragraph::new(line).style(pal.base()), Rect::new(inner.x, y, inner.width, 1));
        row_i += 1;
    }
}

fn draw_intel(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let src = match &d.briefing.source {
        BriefSource::Rules => "RULES".to_string(),
        BriefSource::Model(m) => format!("MODEL {m}"),
    };
    let title = format!("INTEL [{src}]");
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::Intel);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut spans: Vec<Span<'static>> = vec![
        txt("XCHK ", pal.dim_s()),
        txt(
            format!("{} {}/100", d.crosscheck.confidence.label(), d.crosscheck.score),
            conf_style(d.crosscheck.confidence, pal),
        ),
        txt("  PREF ", pal.dim_s()),
        txt(d.crosscheck.preferred.map(|p| p.tag()).unwrap_or_else(|| "none".into()), pal.accent_s()),
    ];
    if let Some(f0) = d.briefing.flags.first() {
        spans.push(txt(format!("  [{}] ", f0.level.tag()), flag_style(f0.level, pal)));
        spans.push(txt(truncate_chars(&f0.title, 22), pal.base()));
    }
    let mut lines = vec![Line::from(spans)];
    lines.push(Line::from(Span::styled(d.briefing.headline.clone(), pal.bright_s())));
    if !d.briefing.radar_hint.is_empty() {
        lines.push(Line::from(Span::styled(d.briefing.radar_hint.clone(), pal.dim_s())));
    }
    let para = Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: false });
    f.render_widget(para, inner);
}

fn draw_sources(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let title = format!("SOURCES // CROSS-CHECK [{} {}/100]", d.crosscheck.confidence.label(), d.crosscheck.score);
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::Sources);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    for s in &d.all_sources {
        let (mark, st) = if s.stale { ("~", pal.warn_s()) } else { ("✓", pal.ok_s()) };
        let tier_st = if s.source.tier == crate::sources::Tier::Official { pal.bright_s() } else { pal.base() };
        lines.push(Line::from(vec![
            txt(format!("{mark} "), st),
            txt(format!("{:<14}", s.source.tag()), tier_st),
            txt(truncate_chars(s.source.name, 26), pal.base()),
            txt(if s.stale { " CACHED" } else { " FRESH" }, pal.dim_s()),
        ]));
    }
    for (s, e) in &d.source_errors {
        lines.push(Line::from(vec![
            txt("✗ ", pal.warn_s()),
            txt(format!("{:<14}", s.tag()), pal.warn_s()),
            txt(truncate_chars(e, 30), pal.dim_s()),
        ]));
    }
    lines.push(Line::from(vec![
        txt("PREF ", pal.dim_s()),
        txt(d.crosscheck.preferred.map(|p| p.tag()).unwrap_or_else(|| "none".into()), pal.accent_s()),
        txt(format!(" · {}", truncate_chars(&d.crosscheck.reason, 48)), pal.base()),
    ]));
    lines.push(Line::from(vec![
        txt("XCHK ", pal.dim_s()),
        txt(format!("{} ", d.crosscheck.confidence.label()), conf_style(d.crosscheck.confidence, pal)),
        txt(
            format!("{} agree · {} disagree · {} n/a", d.crosscheck.agree, d.crosscheck.disagree, d.crosscheck.missing),
            pal.base(),
        ),
    ]));
    let para = Paragraph::new(Text::from(lines)).style(pal.base());
    f.render_widget(para, inner);
}

// ---------- Radar ----------

fn draw_radar(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) -> Option<RadarGeom> {
    if area.width >= 112 {
        let cols = Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)]).split(area);
        let left = Layout::vertical([Constraint::Min(10), Constraint::Length(1)]).split(cols[0]);
        let geom = draw_radar_scope(f, app, left[0], pal, hits);
        draw_radar_timeline(f, app, left[1], pal, hits);
        let right = Layout::vertical([Constraint::Min(10), Constraint::Length(12)]).split(cols[1]);
        draw_radar_info(f, app, right[0], pal, hits);
        draw_xcheck_panel(f, app, right[1], pal, hits);
        geom
    } else if area.height >= 12 {
        let rows = Layout::vertical([Constraint::Min(8), Constraint::Length(1), Constraint::Min(4)]).split(area);
        let geom = draw_radar_scope(f, app, rows[0], pal, hits);
        draw_radar_timeline(f, app, rows[1], pal, hits);
        draw_radar_info(f, app, rows[2], pal, hits);
        geom
    } else {
        draw_radar_scope(f, app, area, pal, hits)
    }
}

/// One-row frame scrubber: click a tick to jump to that radar frame.
fn draw_radar_timeline(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    hits.add(area, HitTarget::Panel(PanelKind::RadarTimeline));
    f.render_widget(Block::default().style(pal.base()), area);
    let n = app.radar.frames.len();
    let label = " TIMELINE ";
    if n == 0 {
        let text = format!("{label}no frames yet — radar refresh with r");
        f.render_widget(Paragraph::new(Line::from(txt(text, pal.dim_s()))).style(pal.base()), area);
        return;
    }
    let cur = app.radar.index.min(n - 1);
    let avail = area.width.saturating_sub(label.chars().count() as u16 + 16).max(1) as usize;
    let visible = n.min(avail);
    let start = if n > visible { cur.saturating_sub(visible / 2).min(n - visible) } else { 0 };
    let mut spans: Vec<Span<'static>> = vec![txt(label, pal.dim_s())];
    let mut ticks: Vec<(usize, u16)> = Vec::new();
    for i in start..start + visible {
        let forecast = app.radar.frames[i].is_forecast;
        let glyph = if i == cur { "█" } else if forecast { "▯" } else { "▮" };
        let style = if i == cur {
            pal.sel()
        } else if forecast {
            pal.accent_s()
        } else {
            pal.base()
        };
        ticks.push((i, area.x + label.chars().count() as u16 + (i - start) as u16));
        spans.push(txt(glyph, style));
    }
    let frame = &app.radar.frames[cur];
    let time = tactical::fmt_local_hhmm(frame.time, &app.active_location().timezone);
    spans.push(txt(
        format!(
            "  F{}/{} {} LCL{} · click tick",
            cur + 1,
            n,
            time,
            if frame.is_forecast { " FCST" } else { "" }
        ),
        pal.dim_s(),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)).style(pal.base()), area);
    for (i, x) in ticks {
        if x < area.x + area.width {
            hits.add(Rect::new(x, area.y, 1, 1), HitTarget::RadarFrame(i));
        }
    }
}

fn draw_radar_scope(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) -> Option<RadarGeom> {
    let frame = app.current_frame();
    let src = app.radar.source.map(|s| s.tag()).unwrap_or_else(|| "NO SRC".into());
    let time_lbl = frame
        .map(|fr| tactical::fmt_local_hhmm(fr.time, &app.active_location().timezone))
        .unwrap_or_else(|| "--:--".into());
    let idx = if app.radar.frames.is_empty() { 0 } else { app.radar.index.min(app.radar.frames.len() - 1) + 1 };
    let title = format!(
        "RADAR SCOPE [{src}] · F{}/{} · {time_lbl} LCL · Z{} · {:.2}KM/CELL",
        idx,
        app.radar.frames.len(),
        app.radar.view.zoom,
        app.radar.view.cell_km()
    );
    let inner = boxed(f, area, Some(&title), pal, true, hits, PanelKind::RadarScope);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    let (cols, rows) = frame.map(|fr| (fr.cols, fr.rows)).unwrap_or((GRID_COLS, GRID_ROWS));
    let vw = (inner.width as usize).min(cols);
    let vh = (inner.height as usize).min(rows);
    let col0 = (cols - vw) / 2;
    let row0 = (rows - vh) / 2;
    let x0 = inner.x + ((inner.width as usize - vw) / 2) as u16;
    let y0 = inner.y + ((inner.height as usize - vh) / 2) as u16;
    let geom = RadarGeom { x: x0, y: y0, w: vw as u16, h: vh as u16, col0, row0 };

    // Bearing ticks on the top border (after the title) and N/E/S/W on the border edges.
    {
        let buf = f.buffer_mut();
        let (bx, by, bw, bh) = (area.x, area.y, area.width, area.height);
        if bw >= 8 && bh >= 4 {
            let tt = truncate_chars(&title, (area.width as usize).saturating_sub(8).max(4));
            let tlen = format!("┤ {tt} ├").chars().count() as u16;
            let mut tx = bx + 1 + tlen + 2;
            if tx + 2 < bx + bw {
                buf.set_string(tx, by, "N", pal.accent_s());
                tx += 2;
            }
            while tx + 2 < bx + bw {
                buf.set_string(tx, by, "┬", pal.dim_s());
                tx += 6;
            }
            let cx = bx + bw / 2;
            let cy = by + bh / 2;
            if cx > bx + 1 && cx + 1 < bx + bw - 1 {
                buf.set_string(cx, by + bh - 1, "S", pal.accent_s());
            }
            buf.set_string(bx, cy, "W", pal.accent_s());
            buf.set_string(bx + bw - 1, cy, "E", pal.accent_s());
        }
    }

    hits.add(Rect::new(x0, y0, vw as u16, vh as u16), HitTarget::Panel(PanelKind::RadarScope));
    for r in 0..vh {
        for c in 0..vw {
            hits.add(
                Rect::new(x0 + c as u16, y0 + r as u16, 1, 1),
                HitTarget::RadarCell { col: col0 + c, row: row0 + r },
            );
        }
    }

    let loc = app.active_location();
    let (cols, rows) = frame.map(|fr| (fr.cols, fr.rows)).unwrap_or((GRID_COLS, GRID_ROWS));
    let view = frame.map(|fr| fr.view).unwrap_or(app.radar.view);
    let loc_cell = radar::location_cell(&view, cols, rows, loc.latitude, loc.longitude);
    let pin_cell = app.radar_pin.and_then(|(lat, lon)| radar::location_cell(&view, cols, rows, lat, lon));
    let hover_cell = match app.hover {
        Some(HitTarget::RadarCell { col, row }) => Some((col, row)),
        _ => None,
    };
    let span_km = view.width_km(cols);
    let ring_km = nice_ring_km(span_km);
    let cell_km = view.cell_km();
    let sweep = app.sweep_deg as f64;
    let map = app.map_cache.as_ref().map(|c| &c.render);
    let buf = f.buffer_mut();
    for r in 0..vh {
        for c in 0..vw {
            let col = col0 + c;
            let row = row0 + r;
            let (sx, sy) = (x0 + c as u16, y0 + r as u16);
            let Some(cell) = buf.cell_mut(Position::new(sx, sy)) else { continue };
            // Echo sits on top of the map underlay. Without frames (loading or
            // error) the scope still draws the map, grid and markers.
            let mut echo = None;
            if let Some(fr) = frame {
                let top_idx = (row * 2) * cols + col;
                let bot_idx = (row * 2 + 1) * cols + col;
                let top_lvl = fr.half_level(top_idx);
                let bot_lvl = fr.half_level(bot_idx);
                if top_lvl > 0 || bot_lvl > 0 {
                    echo = Some((top_lvl, bot_lvl, top_idx, bot_idx));
                }
            }
            if let Some((top_lvl, bot_lvl, top_idx, bot_idx)) = echo {
                let fr = frame.expect("echo implies a frame");
                cell.set_symbol("▀");
                cell.set_fg(if top_lvl > 0 { echo_color_c(top_lvl, fr.half_kind(top_idx)) } else { EMPTY_HALF });
                cell.set_bg(if bot_lvl > 0 { echo_color_c(bot_lvl, fr.half_kind(bot_idx)) } else { EMPTY_HALF });
                continue;
            }
            let east = (col as f64 + 0.5 - cols as f64 / 2.0) * cell_km;
            let north = (rows as f64 / 2.0 - (row as f64 + 0.5)) * cell_km;
            let dist = (east * east + north * north).sqrt();
            let bearing = (east.atan2(north).to_degrees() + 360.0) % 360.0;
            let map_cell = map.and_then(|m| m.cell(cols, col, row));
            let mut ch = ' ';
            let mut style = Style::default().fg(pal.dim).bg(pal.black);
            let mut on_map = false;
            let mut terrain = false;
            if let Some(mc) = map_cell {
                ch = mc.glyph;
                style = map_style_c(mc.kind, pal);
                on_map = true;
                terrain = mc.kind == crate::mapdata::MapKind::Relief;
            }
            // Range rings and the centre cross stay visible over hillshade
            // cells, so terrain never hides the scope grid.
            if !on_map || terrain {
                if !on_map && (col % 10 == 0 || row % 5 == 0) {
                    ch = '.';
                }
                if dist > cell_km * 0.8 {
                    let k = (dist / ring_km).round();
                    if k >= 1.0 && (dist - k * ring_km).abs() <= cell_km * 0.55 {
                        ch = '·';
                        if terrain {
                            style = Style::default().fg(pal.dim).bg(pal.black);
                        }
                    }
                }
                if east.abs() <= cell_km * 0.5 && north.abs() <= cell_km * 0.5 {
                    ch = '+';
                    style = pal.accent_s();
                } else if !on_map && north.abs() <= cell_km * 0.35 {
                    ch = '-';
                } else if !on_map && east.abs() <= cell_km * 0.5 {
                    ch = '|';
                }
            } else if east.abs() <= cell_km * 0.5 && north.abs() <= cell_km * 0.5 {
                ch = '+';
                style = pal.accent_s();
            }
            if app.config.sweep {
                let delta = (sweep - bearing).rem_euclid(360.0);
                if delta <= 3.0 {
                    ch = sweep_char(sweep);
                    style = pal.accent_s();
                } else if delta <= 16.0 && ch == ' ' {
                    ch = '·';
                }
            }
            cell.set_symbol(&ch.to_string());
            cell.set_style(style);
        }
    }
    // City markers and labels sit on top of echo and map.
    if let Some(m) = map {
        for &(cc, rr, _tier) in &m.city_marks {
            if cc >= col0 && cc < col0 + vw && rr >= row0 && rr < row0 + vh {
                if let Some(cell) = buf.cell_mut(Position::new(x0 + (cc - col0) as u16, y0 + (rr - row0) as u16)) {
                    cell.set_symbol("•");
                    cell.set_style(Style::default().fg(CITY_MARK_COLOR).bg(pal.black));
                }
            }
        }
        for label in &m.labels {
            if label.row < row0 || label.row >= row0 + vh {
                continue;
            }
            for (k, ch) in label.text.chars().enumerate() {
                let cc = label.col + k;
                if cc < col0 || cc >= col0 + vw {
                    continue;
                }
                if let Some(cell) = buf.cell_mut(Position::new(x0 + (cc - col0) as u16, y0 + (label.row - row0) as u16)) {
                    cell.set_symbol(&ch.to_string());
                    cell.set_style(Style::default().fg(CITY_LABEL_COLOR).bg(pal.black));
                }
            }
        }
    }
    // Station, pin and hover markers sit on top of everything.
    let mut marker = |col: usize, row: usize, glyph: &str, style: Style| {
        if col >= col0 && col < col0 + vw && row >= row0 && row < row0 + vh {
            if let Some(cell) = buf.cell_mut(Position::new(x0 + (col - col0) as u16, y0 + (row - row0) as u16)) {
                cell.set_symbol(glyph);
                cell.set_style(style);
            }
        }
    };
    if let Some((lc, lr)) = loc_cell {
        marker(lc, lr, "◉", pal.bright_s());
    }
    if let Some((pc, pr)) = pin_cell {
        marker(pc, pr, "◆", pal.accent_s());
    }
    if let Some((hc, hr)) = hover_cell {
        marker(hc, hr, "┼", pal.accent_s());
    }
    if frame.is_none() && vh >= 1 {
        let msg = match &app.radar.error {
            Some(e) => format!("RADAR UNAVAILABLE — {} · R refresh · right-click menu", truncate_chars(e, 90)),
            None => format!("ACQUIRING RADAR {}…", spinner(app)),
        };
        let line = Rect::new(x0, y0 + vh as u16 - 1, vw as u16, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, pal.bright_s())))
                .style(pal.base())
                .alignment(Alignment::Center),
            line,
        );
    }
    Some(geom)
}

fn track_label(t: Track) -> &'static str {
    match t {
        Track::None => "NONE",
        Track::AtLocation => "OVERHEAD",
        Track::Likely => "LIKELY",
        Track::Possible => "POSSIBLE",
        Track::Unlikely => "UNLIKELY",
    }
}

fn draw_radar_info(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let title = "RADAR INFO";
    let inner = boxed(f, area, Some(title), pal, false, hits, PanelKind::RadarInfo);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let loc = app.active_location();
    let view = app.radar.view;
    let src = app.radar.source.map(|s| s.label()).unwrap_or_else(|| "not loaded".into());
    let frame = app.current_frame();
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![
        txt("SOURCE ", pal.dim_s()),
        txt(src, pal.bright_s()),
    ]));
    lines.push(Line::from(vec![
        txt("LAYER  ", pal.dim_s()),
        txt(app.config.radar_product.label(), pal.accent_s()),
        txt(" · MAP ", pal.dim_s()),
        txt(app.config.map.label(), pal.accent_s()),
        txt(" · Natural Earth + ETOPO + roads", pal.dim_s()),
    ]));
    if let Some(fr) = frame {
        let idx = app.radar.index.min(app.radar.frames.len().saturating_sub(1)) + 1;
        lines.push(Line::from(vec![
            txt("FRAME  ", pal.dim_s()),
            txt(
                format!(
                    "{idx}/{} · {} LCL · {}{}",
                    app.radar.frames.len(),
                    tactical::fmt_local_hhmm(fr.time, &loc.timezone),
                    tactical::fmt_utc(fr.time),
                    if fr.is_forecast { " · FORECAST" } else { "" }
                ),
                pal.base(),
            ),
        ]));
    }
    let span = view.width_km(GRID_COLS);
    let ring_km = nice_ring_km(span);
    let cell_km = view.cell_km();
    lines.push(Line::from(vec![
        txt("VIEW   ", pal.dim_s()),
        txt(
            format!(
                "{} · {:.0} km · Z{} · {:.2} km/cell",
                tactical::fmt_latlon(view.center_lat, view.center_lon),
                span,
                view.zoom,
                cell_km
            ),
            pal.base(),
        ),
    ]));
    lines.push(Line::from(vec![
        txt("SCALE  ", pal.dim_s()),
        txt(
            format!("1 cell = {:.2} km · ring {:.0} km · view {:.0} km", cell_km, ring_km, span),
            pal.base(),
        ),
    ]));
    lines.push(Line::from(vec![
        txt("LEGEND ", pal.dim_s()),
        txt("dBZ-like classes, rain vs snow", pal.dim_s()),
    ]));
    let mut rain_leg: Vec<Span<'static>> = vec![txt("RAIN   ", pal.dim_s())];
    let mut snow_leg: Vec<Span<'static>> = vec![txt("SNOW   ", pal.dim_s())];
    for lvl in 1..=5u8 {
        let st_r = Style::default().fg(echo_color_c(lvl, radar::KIND_RAIN)).bg(pal.black);
        rain_leg.push(txt("█", st_r));
        rain_leg.push(txt(format!("{} ", radar::dbz_class(lvl)), pal.dim_s()));
        let st_s = Style::default().fg(echo_color_c(lvl, radar::KIND_SNOW)).bg(pal.black);
        snow_leg.push(txt("█", st_s));
        snow_leg.push(txt(format!("{} ", radar::dbz_class(lvl)), pal.dim_s()));
    }
    lines.push(Line::from(rain_leg));
    lines.push(Line::from(snow_leg));
    if let Some(an) = &app.radar.analysis {
        lines.push(Line::from(vec![
            txt("ECHO   ", pal.dim_s()),
            txt(
                format!(
                    "cover {:.1}% · peak {} · here {}",
                    an.coverage_pct,
                    level_label(an.max_level),
                    level_label(an.at_location_level)
                ),
                pal.base(),
            ),
        ]));
        let near = match (an.nearest_km, an.nearest_bearing_deg) {
            (Some(km), Some(b)) => format!("{:.0} km {}", km, compass(b)),
            _ => "none".into(),
        };
        let motion = match (an.motion_dir_deg, an.motion_speed_kmh) {
            (Some(d), Some(s)) => format!(" · move {} {:.0} km/h", compass(d), s),
            _ => String::new(),
        };
        let eta = an.precip_eta_min.map(|m| format!(" · ETA {m:.0} min")).unwrap_or_default();
        lines.push(Line::from(vec![
            txt("TRACK  ", pal.dim_s()),
            txt(format!("{} · near {}{}{}", track_label(an.track), near, motion, eta), pal.base()),
        ]));
    }
    if let Some(x) = &app.radar.xcheck {
        lines.push(Line::from(vec![
            txt("XCHK   ", pal.dim_s()),
            txt(
                format!("[{}] radar coverage", x.status.tag()),
                if x.status == crate::crosscheck::CheckStatus::Agree { pal.ok_s() } else { pal.warn_s() },
            ),
            txt(format!(" · {}", x.note), pal.base()),
        ]));
    } else {
        lines.push(Line::from(vec![
            txt("XCHK   ", pal.dim_s()),
            txt("no radar coverage comparison yet", pal.dim_s()),
        ]));
    }
    match app.radar_pin {
        Some((lat, lon)) => {
            let (cols, rows) = frame.map(|fr| (fr.cols, fr.rows)).unwrap_or((GRID_COLS, GRID_ROWS));
            let dist = crate::sources::haversine_km(loc.latitude, loc.longitude, lat, lon);
            let level_txt = match radar::location_cell(&view, cols, rows, lat, lon) {
                Some((c, r)) => {
                    let lvl = frame.map(|fr| fr.cell_level(c, r)).unwrap_or(0);
                    let kind = frame.map(|fr| fr.cell_kind(c, r)).unwrap_or(0);
                    let kind_txt = if lvl == 0 {
                        String::new()
                    } else if kind == radar::KIND_SNOW {
                        " snow".to_string()
                    } else {
                        " rain".to_string()
                    };
                    format!("lvl {lvl} {}{}", level_label(lvl), kind_txt)
                }
                None => "outside view".into(),
            };
            lines.push(Line::from(vec![
                txt("PIN    ", pal.dim_s()),
                txt(format!("{}", tactical::fmt_latlon(lat, lon)), pal.accent_s()),
                txt(format!(" · {level_txt} · {:.0} km from center", dist), pal.base()),
            ]));
        }
        None => lines.push(Line::from(vec![
            txt("PIN    ", pal.dim_s()),
            txt("none — click the scope to pin a cell", pal.dim_s()),
        ])),
    }
    if let Some(HitTarget::RadarCell { col, row }) = app.hover {
        if let Some(fr) = frame {
            let c = col.min(fr.cols.saturating_sub(1));
            let r = row.min(fr.rows.saturating_sub(1));
            let (lat, lon) = radar::cell_latlon(&view, fr.cols, fr.rows, c, r);
            let lvl = fr.cell_level(c, r);
            let kind = if lvl == 0 { String::new() } else if fr.cell_kind(c, r) == radar::KIND_SNOW { " snow".into() } else { " rain".into() };
            lines.push(Line::from(vec![
                txt("CURSOR ", pal.dim_s()),
                txt(
                    format!("{} · lvl {lvl} {}{kind}", tactical::fmt_latlon(lat, lon), level_label(lvl)),
                    pal.accent_s(),
                ),
            ]));
        }
    }
    let para = Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: false });
    f.render_widget(para, inner);
}

// ---------- Outlook, sources and watch overlays ----------

fn outlook_sections(app: &App, pal: &Palette, width: usize) -> Vec<(&'static str, Vec<Line<'static>>)> {
    let Some(d) = &app.data else { return Vec::new() };
    let u = app.units();
    let w = &d.weather;
    let loc = app.active_location();
    let c = &w.current;
    // Derived fields (visibility, UV, past hours, yesterday) come from the
    // official payload when it has them, else from the cross-check source.
    let rich = app.extras_weather().unwrap_or(w);
    let mut out: Vec<(&'static str, Vec<Line<'static>>)> = Vec::new();

    // Wind compass.
    let dial = crate::outlook::compass_dial(c.wind_dir_deg);
    let (shift, diff) = crate::outlook::wind_shift(rich);
    let mut wind: Vec<Line<'static>> = Vec::new();
    for (i, row) in dial.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = vec![txt(format!(" {row}  "), pal.accent_s())];
        match i {
            1 => {
                spans.push(txt("WIND ", pal.dim_s()));
                spans.push(txt(
                    format!("{} {:.0}°  {}", compass(c.wind_dir_deg), c.wind_dir_deg, u.fmt_wind(c.wind_kmh)),
                    pal.bright_s(),
                ));
            }
            2 => {
                spans.push(txt("GUST ", pal.dim_s()));
                spans.push(txt(c.gust_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into()), pal.base()));
                spans.push(txt("  TURN ", pal.dim_s()));
                spans.push(txt(diff.map(|v| format!("{v:+.0}°")).unwrap_or_else(|| "-".into()), pal.base()));
            }
            3 => {
                spans.push(txt(
                    truncate_chars(&format!("PAST 6H {shift}"), width.saturating_sub(16)),
                    pal.base(),
                ));
            }
            _ => {}
        }
        wind.push(Line::from(spans));
    }
    out.push(("WIND // COMPASS", wind));

    // Hourly temperature curve and precipitation chance bars.
    let hours = rich.next_hours(24);
    let temps: Vec<f64> = hours.iter().map(|h| h.temp_c).collect();
    let pops: Vec<Option<f64>> = hours.iter().map(|h| h.precip_prob).collect();
    let finite: Vec<f64> = temps.iter().copied().filter(|v| v.is_finite()).collect();
    let lo = finite.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = finite.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let cw = width.saturating_sub(16).clamp(6, 24);
    let range = if finite.is_empty() { "-".into() } else { format!("{} → {}", u.fmt_temp_short(lo), u.fmt_temp_short(hi)) };
    let mut hourly: Vec<Line<'static>> = vec![
        Line::from(vec![
            txt("TEMP  ", pal.dim_s()),
            txt(crate::outlook::sparkline(&temps, cw), pal.bright_s()),
            txt(format!("  {range}"), pal.base()),
        ]),
        Line::from(vec![
            txt("      ", pal.dim_s()),
            txt(crate::outlook::hour_axis(hours, cw), pal.dim_s()),
        ]),
        Line::from(vec![
            txt("P%    ", pal.dim_s()),
            txt(crate::outlook::precip_bars(&pops, cw), pal.accent_s()),
        ]),
        Line::from(vec![
            txt("      ", pal.dim_s()),
            txt(crate::outlook::hour_axis(hours, cw), pal.dim_s()),
        ]),
    ];
    if let Some(h) = hours.iter().find(|h| h.snow_cm >= 0.05 || h.rain_mm >= 0.1 || h.precip_prob.unwrap_or(0.0) >= 50.0) {
        let what = if h.snow_cm >= 0.05 {
            format!("snow {}", u.fmt_snow(h.snow_cm))
        } else if h.rain_mm >= 0.1 {
            format!("rain {}", u.fmt_precip(h.rain_mm))
        } else {
            format!("P{:.0}%", h.precip_prob.unwrap_or(0.0))
        };
        hourly.push(Line::from(vec![
            txt("NEXT PRECIP ", pal.dim_s()),
            txt(format!("{} {what}", h.time.format("%H:%M")), pal.accent_s()),
        ]));
    } else {
        hourly.push(Line::from(txt("Next 24h look dry.", pal.dim_s())));
    }
    out.push(("NEXT 24H // TEMP + PRECIP CHANCE", hourly));

    // Seven day high/low range bars.
    let days_owned = rich.upcoming_days();
    let days: Vec<_> = days_owned.iter().take(7).copied().collect();
    let (wlo, whi) = crate::outlook::week_bounds(&days);
    let bar_w = width.saturating_sub(46).clamp(6, 20);
    let mut weekly: Vec<Line<'static>> = Vec::new();
    for (i, day) in days.iter().enumerate() {
        let name = match i {
            0 => "TODAY".to_string(),
            1 => "TMRW".to_string(),
            _ => day.date.format("%a").to_string().to_uppercase(),
        };
        let span = (whi - wlo).max(1e-9);
        let a = (((day.tmin_c - wlo) / span) * bar_w as f64).round().clamp(0.0, bar_w as f64 - 1.0) as usize;
        let b = (((day.tmax_c - wlo) / span) * bar_w as f64).round().clamp(0.0, bar_w as f64 - 1.0) as usize;
        let (s, e) = if a <= b { (a, b) } else { (b, a) };
        let bar: String = (0..bar_w).map(|k| if k >= s && k <= e { '█' } else { '·' }).collect();
        let precip = if day.snow_sum_cm >= 0.05 {
            u.fmt_snow(day.snow_sum_cm)
        } else {
            u.fmt_precip(day.rain_sum_mm)
        };
        weekly.push(Line::from(vec![
            txt(format!("{name:<5} "), pal.base()),
            txt(bar, pal.accent_s()),
            txt(
                format!(
                    " {:>4}/{:<4} P{:.0}% {}",
                    u.fmt_temp_short(day.tmax_c),
                    u.fmt_temp_short(day.tmin_c),
                    day.precip_prob_max.unwrap_or(0.0),
                    precip
                ),
                pal.base(),
            ),
        ]));
    }
    out.push(("7-DAY // HI-LO RANGE + PRECIP", weekly));

    // Precipitation totals.
    let t = crate::outlook::totals(rich);
    let totals = vec![
        Line::from(vec![
            txt("NEXT 24H   ", pal.dim_s()),
            txt(format!("rain {}", u.fmt_precip(t.rain_24_mm)), pal.bright_s()),
            txt(" · ", pal.dim_s()),
            txt(format!("snow {}", u.fmt_snow(t.snow_24_cm)), pal.bright_s()),
        ]),
        Line::from(vec![
            txt("NEXT 7 DAYS ", pal.dim_s()),
            txt(format!("rain {}", u.fmt_precip(t.rain_7_mm)), pal.bright_s()),
            txt(" · ", pal.dim_s()),
            txt(format!("snow {}", u.fmt_snow(t.snow_7_cm)), pal.bright_s()),
        ]),
    ];
    out.push(("PRECIP TOTALS", totals));

    // Sun, moon, air quality and update time.
    let mut sky: Vec<Line<'static>> = Vec::new();
    // Official sunrise/sunset win when present; UV max comes from the richer payload.
    let sun_day = w
        .today()
        .filter(|t| !t.sunrise.is_empty() && !t.sunset.is_empty())
        .or_else(|| rich.today());
    let uv_max = rich.today().and_then(|t| t.uv_max).or_else(|| w.today().and_then(|t| t.uv_max));
    if let Some(today) = sun_day {
        let (_, moon, glyph) = crate::outlook::moon_phase(today.date);
        sky.push(Line::from(vec![
            txt("SUNRISE ", pal.dim_s()),
            txt(crate::outlook::hhmm(&today.sunrise), pal.bright_s()),
            txt("  SUNSET ", pal.dim_s()),
            txt(crate::outlook::hhmm(&today.sunset), pal.bright_s()),
            txt("  DAY ", pal.dim_s()),
            txt(crate::outlook::day_length_text(today), pal.base()),
        ]));
        sky.push(Line::from(vec![
            txt("MOON ", pal.dim_s()),
            txt(format!("{glyph} {moon}"), pal.base()),
            txt("  UV MAX ", pal.dim_s()),
            txt(
                uv_max.map(|v| format!("{v:.1} ({})", crate::outlook::uv_label(v))).unwrap_or_else(|| "-".into()),
                pal.base(),
            ),
        ]));
    }
    match (&app.aqhi, loc.country_code.eq_ignore_ascii_case("CA")) {
        (Some(a), _) => {
            let (band, meaning) = crate::outlook::aqhi_category(a.value);
            sky.push(Line::from(vec![
                txt("AQHI ", pal.dim_s()),
                txt(format!("{:.1} {band} — {meaning}", a.value), pal.bright_s()),
                txt(
                    format!(" · {} · {}Z", a.station, a.observed.get(11..16).unwrap_or("-")),
                    pal.dim_s(),
                ),
            ]));
        }
        (None, true) => sky.push(Line::from(vec![
            txt("AQHI ", pal.dim_s()),
            txt(app.aqhi_error.clone().unwrap_or_else(|| "no station nearby".into()), pal.dim_s()),
        ])),
        (None, false) => sky.push(Line::from(vec![
            txt("AQHI ", pal.dim_s()),
            txt("n/a outside Canada", pal.dim_s()),
        ])),
    }
    let upd = w.unix_to_local(w.fetched_at);
    sky.push(Line::from(vec![
        txt("LAST GOOD ", pal.dim_s()),
        txt(
            if d.weather_stale {
                format!("{} LCL — cached, network dropped", upd.format("%H:%M"))
            } else {
                format!("{} LCL", upd.format("%H:%M"))
            },
            if d.weather_stale { pal.warn_s() } else { pal.base() },
        ),
        txt(format!("  OBS {}", c.time.format("%H:%M")), pal.dim_s()),
    ]));
    out.push(("SUN // MOON // AIR // UPDATE", sky));

    // Yesterday comparison.
    let ytext = crate::outlook::yesterday_text(rich, &u);
    let mut ylines: Vec<Line<'static>> = wrap_text(&ytext, width.max(12))
        .into_iter()
        .map(|l| Line::from(Span::styled(l, pal.base())))
        .collect();
    if let Some(y) = crate::outlook::yesterday_day(rich) {
        ylines.push(Line::from(vec![
            txt("WIND MAX ", pal.dim_s()),
            txt(u.fmt_wind(y.wind_max_kmh), pal.base()),
            txt("  GUST ", pal.dim_s()),
            txt(y.gust_max_kmh.map(|g| u.fmt_wind(g)).unwrap_or_else(|| "-".into()), pal.base()),
            txt(format!("  P{:.0}%", y.precip_prob_max.unwrap_or(0.0)), pal.dim_s()),
        ]));
    }
    out.push(("YESTERDAY COMPARISON", ylines));
    out
}

fn draw_outlook_panel(f: &mut Frame, title: &str, lines: Vec<Line<'static>>, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let inner = boxed(f, area, Some(title), pal, false, hits, PanelKind::Outlook);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    f.render_widget(Paragraph::new(Text::from(lines)).style(pal.base()), inner);
}

fn draw_outlook(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if app.data.is_none() {
        draw_state(f, app, area, pal, hits);
        return;
    }
    if area.width >= 108 {
        let cols = Layout::horizontal([Constraint::Percentage(52), Constraint::Percentage(48)]).split(area);
        let left = Layout::vertical([Constraint::Length(10), Constraint::Min(6), Constraint::Length(5)]).split(cols[0]);
        let right = Layout::vertical([Constraint::Length(8), Constraint::Length(6), Constraint::Min(8)]).split(cols[1]);
        let sec_w = (area.width / 2) as usize;
        let mut it = outlook_sections(app, pal, sec_w).into_iter();
        let wind = it.next().unwrap_or(("WIND // COMPASS", Vec::new()));
        let hourly = it.next().unwrap_or(("NEXT 24H", Vec::new()));
        let weekly = it.next().unwrap_or(("7-DAY", Vec::new()));
        let totals = it.next().unwrap_or(("PRECIP TOTALS", Vec::new()));
        let sky = it.next().unwrap_or(("SUN // MOON", Vec::new()));
        let yesterday = it.next().unwrap_or(("YESTERDAY", Vec::new()));
        draw_outlook_panel(f, wind.0, wind.1, left[0], pal, hits);
        draw_outlook_panel(f, hourly.0, hourly.1, left[1], pal, hits);
        draw_outlook_panel(f, totals.0, totals.1, left[2], pal, hits);
        draw_outlook_panel(f, sky.0, sky.1, right[0], pal, hits);
        draw_outlook_panel(f, yesterday.0, yesterday.1, right[1], pal, hits);
        draw_outlook_panel(f, weekly.0, weekly.1, right[2], pal, hits);
    } else {
        let inner = boxed(f, area, Some("OUTLOOK // SCROLL"), pal, false, hits, PanelKind::Outlook);
        if inner.width == 0 || inner.height == 0 {
            return;
        }
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (title, sec) in outlook_sections(app, pal, inner.width as usize) {
            lines.push(Line::from(Span::styled(format!("── {title} ──"), pal.accent_s())));
            lines.extend(sec);
            lines.push(Line::from(""));
        }
        f.render_widget(
            Paragraph::new(Text::from(lines)).style(pal.base()).scroll((app.briefing_scroll, 0)),
            inner,
        );
    }
}

/// Full-screen source view: station/grid origin for each value, then the
/// field-by-field cross-check between official and third-party sources.
fn draw_sources_full(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if app.data.is_none() {
        draw_state(f, app, area, pal, hits);
        return;
    }
    let inner = boxed(f, area, Some("STATIONS // SOURCES // CROSS-CHECK"), pal, false, hits, PanelKind::Sources);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let Some(d) = &app.data else { return };
    let loc = app.active_location();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let head = |lines: &mut Vec<Line<'static>>, s: &str| lines.push(Line::from(Span::styled(s.to_string(), pal.accent_s())));
    let freshness = |stale: bool| if stale { "CACHED (last good data)" } else { "FRESH" };

    head(&mut lines, "PRIMARY SOURCE // VALUE PROVENANCE");
    let w = &d.weather;
    lines.push(Line::from(vec![
        txt(" ", pal.dim_s()),
        txt(format!("{} · {}", d.source.label(), d.source.tag()), pal.bright_s()),
    ]));
    lines.push(Line::from(Span::styled(
        format!(
            "   origin: {} · obs {} LCL · fetched {} LCL · {}",
            if w.origin.is_empty() { "source point" } else { w.origin.as_str() },
            w.current.time.format("%Y-%m-%d %H:%M"),
            w.unix_to_local(w.fetched_at).format("%Y-%m-%d %H:%M"),
            freshness(d.weather_stale)
        ),
        if d.weather_stale { pal.warn_s() } else { pal.base() },
    )));
    lines.push(Line::from(Span::styled(
        format!("   point: {:.4}, {:.4} · timezone {}", loc.latitude, loc.longitude, w.timezone),
        pal.dim_s(),
    )));
    lines.push(Line::from(""));

    head(&mut lines, "ALL SOURCES THAT ANSWERED");
    for s in &d.all_sources {
        let (mark, st) = if s.stale { ("~", pal.warn_s()) } else { ("✓", pal.ok_s()) };
        lines.push(Line::from(vec![
            txt(format!(" {mark} "), st),
            txt(format!("{:<12}", s.source.tag()), pal.bright_s()),
            txt(s.source.label(), pal.base()),
            txt(format!("  {}", freshness(s.stale)), if s.stale { pal.warn_s() } else { pal.dim_s() }),
        ]));
        let wx = &s.data;
        let origin = if wx.origin.is_empty() { "source point" } else { wx.origin.as_str() };
        lines.push(Line::from(Span::styled(
            format!(
                "      origin {} · obs {} LCL · fetched {} LCL · temp {} / feels {} · wind {} · precip {}",
                origin,
                wx.current.time.format("%H:%M"),
                wx.unix_to_local(wx.fetched_at).format("%H:%M"),
                app.units().fmt_temp(wx.current.temp_c),
                app.units().fmt_temp(wx.current.feels_c),
                app.units().fmt_wind(wx.current.wind_kmh),
                app.units().fmt_precip(wx.current.precip_mm)
            ),
            pal.dim_s(),
        )));
    }
    for (s, e) in &d.source_errors {
        lines.push(Line::from(Span::styled(
            format!(" ✗ {:<12} unavailable — {e}", s.tag()),
            pal.warn_s(),
        )));
    }
    lines.push(Line::from(""));

    head(&mut lines, "FIELD-BY-FIELD CROSS-CHECK (official vs third-party)");
    let cc = &d.crosscheck;
    if cc.single_source {
        lines.push(Line::from(Span::styled(
            " Only one source answered — no field comparison possible; confidence capped.",
            pal.warn_s(),
        )));
    }
    for fc in &cc.fields {
        let st = match fc.status {
            crate::crosscheck::CheckStatus::Agree => pal.ok_s(),
            crate::crosscheck::CheckStatus::Disagree => pal.warn_s(),
            crate::crosscheck::CheckStatus::Missing => pal.dim_s(),
        };
        lines.push(Line::from(vec![
            txt(format!(" [{}] ", fc.status.tag()), st),
            txt(format!("{}: ", fc.field), pal.base()),
            txt(fc.note.clone(), if fc.status == crate::crosscheck::CheckStatus::Disagree { pal.warn_s() } else { pal.base() }),
        ]));
        if fc.status == crate::crosscheck::CheckStatus::Disagree {
            lines.push(Line::from(Span::styled(
                format!("      why: {}", crate::crosscheck::explain_field(fc)),
                pal.dim_s(),
            )));
        }
    }
    lines.push(Line::from(""));

    head(&mut lines, "RADAR SOURCE");
    match app.radar.source {
        Some(s) => lines.push(Line::from(vec![
            txt(" ", pal.dim_s()),
            txt(s.label(), pal.bright_s()),
            txt(" · frames for the radar view", pal.dim_s()),
        ])),
        None => lines.push(Line::from(Span::styled(" not loaded yet", pal.dim_s()))),
    }
    if let Some(x) = &app.radar.xcheck {
        lines.push(Line::from(vec![
            txt(format!(" [{}] ", x.status.tag()), if x.status == crate::crosscheck::CheckStatus::Agree { pal.ok_s() } else { pal.warn_s() }),
            txt(x.note.clone(), pal.base()),
        ]));
    }
    lines.push(Line::from(""));

    head(&mut lines, "CONFIDENCE");
    lines.push(Line::from(vec![
        txt(format!(" {} {}/100", cc.confidence.label(), cc.score), conf_style(cc.confidence, pal)),
        txt(format!(" · preferred {}", cc.preferred.map(|p| p.tag()).unwrap_or_else(|| "none".into())), pal.accent_s()),
        txt(format!(" · {} agree, {} disagree, {} n/a", cc.agree, cc.disagree, cc.missing), pal.base()),
    ]));
    for r in &cc.reasons {
        lines.push(Line::from(Span::styled(format!(" · {r}"), pal.dim_s())));
    }
    for l in wrap_text(&format!("{} {}", cc.summary, cc.reason), inner.width as usize) {
        lines.push(Line::from(Span::styled(l, pal.base())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "↑↓ / wheel scroll · right-click copies · X exports this view",
        pal.dim_s(),
    )));
    f.render_widget(
        Paragraph::new(Text::from(lines)).style(pal.base()).scroll((app.briefing_scroll, 0)),
        inner,
    );
}

/// Personal watch rule editor overlay (key w).
fn draw_watch(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let n = app.config.watch.len() as u16;
    let w = 88.min(area.width.saturating_sub(4)).max(40);
    let h = (n + 7).min(area.height.saturating_sub(2)).max(7);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    let inner = boxed(f, rect, Some("MY WATCH // PERSONAL ALERTS"), pal, true, hits, PanelKind::Watch);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        "Up/Down select · Space/Enter on-off · +/- threshold · A add · X remove · W/Esc close",
        pal.dim_s(),
    )));
    if app.config.watch.is_empty() {
        lines.push(Line::from(Span::styled("No rules yet — press A to add one.", pal.base())));
    }
    for (i, r) in app.config.watch.iter().enumerate() {
        let y = inner.y + 1 + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let active = app.triggers.iter().find(|t| t.rule_id == r.id());
        let selected = i == app.watch_sel;
        let style = if selected { pal.sel() } else { pal.base() };
        let on = if r.enabled { "●" } else { "○" };
        let status = if let Some(t) = active {
            format!("ACTIVE — {}", t.detail)
        } else if !r.enabled {
            "off".to_string()
        } else {
            r.kind.meaning().to_string()
        };
        let raw = format!(
            " {} {on} {:<14} {:>10}  {}",
            if selected { "▸" } else { " " },
            r.kind.label(),
            r.threshold_text(),
            status
        );
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(pad_line(&raw, inner.width as usize), style))).style(pal.base()),
            row,
        );
        hits.add(row, HitTarget::WatchRow(i));
    }
    let note_y = inner.y + inner.height.saturating_sub(2);
    let note = Line::from(vec![
        txt("New hits ", pal.dim_s()),
        txt("flash in the banner", pal.bright_s()),
        txt(", write a line to ", pal.dim_s()),
        txt(crate::watch::log_path().display().to_string(), pal.base()),
        txt(" and ring the bell.", pal.dim_s()),
    ]);
    f.render_widget(Paragraph::new(note).style(pal.base()), Rect::new(inner.x, note_y, inner.width, 1));
    f.render_widget(
        Paragraph::new(Line::from(Span::styled("Click a row to turn it on or off · click outside closes", pal.dim_s()))).style(pal.base()),
        Rect::new(inner.x, inner.y + inner.height.saturating_sub(1), inner.width, 1),
    );
}

fn style_check_line(line: &str, pal: &Palette) -> Line<'static> {
    let style = if line.starts_with("[AGREE]") {
        pal.ok_s()
    } else if line.starts_with("[DISAGREE]") {
        pal.warn_s()
    } else if line.starts_with("[N/A]") {
        pal.dim_s()
    } else if line.starts_with("CONFIDENCE") {
        pal.bright_s()
    } else {
        pal.base()
    };
    Line::from(Span::styled(line.to_string(), style))
}

fn draw_xcheck_panel(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let title = format!("CROSS-CHECK [XCHK {} {}/100]", d.crosscheck.confidence.label(), d.crosscheck.score);
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::CrossCheck);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if d.briefing.crosscheck.is_empty() {
        f.render_widget(Paragraph::new(txt("No cross-check data yet", pal.dim_s())).style(pal.base()), inner);
        return;
    }
    let lines: Vec<Line<'static>> = d.briefing.crosscheck.iter().map(|l| style_check_line(l, pal)).collect();
    let para = Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: false });
    f.render_widget(para, inner);
}

// ---------- Briefing ----------

fn draw_briefing(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if app.data.is_none() {
        draw_state(f, app, area, pal, hits);
        return;
    }
    if area.width >= 100 {
        let cols = Layout::horizontal([Constraint::Percentage(56), Constraint::Percentage(44)]).split(area);
        draw_intel_full(f, app, cols[0], pal, hits);
        let right = Layout::vertical([Constraint::Min(8), Constraint::Length(7)]).split(cols[1]);
        draw_xcheck_panel(f, app, right[0], pal, hits);
        draw_sources(f, app, right[1], pal, hits);
    } else {
        let rows = Layout::vertical([Constraint::Min(5), Constraint::Min(4)]).split(area);
        draw_intel_full(f, app, rows[0], pal, hits);
        draw_xcheck_panel(f, app, rows[1], pal, hits);
    }
}

fn draw_intel_full(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let b = &d.briefing;
    let src = match &b.source {
        BriefSource::Rules => "RULE ENGINE".to_string(),
        BriefSource::Model(m) => format!("MODEL {m}"),
    };
    let title = format!("INTEL // BRIEFING [{src}]");
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::Briefing);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(vec![txt("SOURCE ", pal.dim_s()), txt(src, pal.bright_s()), txt(" · rules compute, model narrates", pal.dim_s())]));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(b.headline.clone(), pal.bright_s())));
    lines.push(Line::from(""));
    lines.push(Line::from(txt("WHAT CHANGED SINCE LAST REFRESH", pal.accent_s())));
    lines.push(Line::from(Span::styled(b.changes.clone(), pal.base())));
    lines.push(Line::from(""));
    lines.push(Line::from(txt("HISTORY TREND", pal.accent_s())));
    lines.push(Line::from(Span::styled(b.history.clone(), pal.base())));
    lines.push(Line::from(""));
    lines.push(Line::from(txt("NEXT 12 HOURS", pal.accent_s())));
    lines.push(Line::from(Span::styled(b.next12h.clone(), pal.base())));
    lines.push(Line::from(""));
    lines.push(Line::from(txt("COMMUTE / TRAVEL", pal.accent_s())));
    lines.push(Line::from(Span::styled(b.commute.clone(), pal.base())));
    lines.push(Line::from(""));
    lines.push(Line::from(txt("FLAGS", pal.accent_s())));
    if b.flags.is_empty() {
        lines.push(Line::from(Span::styled("none", pal.dim_s())));
    } else {
        for fl in &b.flags {
            lines.push(Line::from(vec![
                txt(format!("[{}] ", fl.level.tag()), flag_style(fl.level, pal)),
                txt(format!("{} — ", fl.title), pal.bright_s()),
                txt(fl.detail.clone(), pal.base()),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(txt("RADAR HINT", pal.accent_s())));
    lines.push(Line::from(Span::styled(b.radar_hint.clone(), pal.base())));
    if let Some(n) = &b.note {
        lines.push(Line::from(Span::styled(format!("NOTE: {n}"), pal.warn_s())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(txt("SOURCE CROSS-CHECK", pal.accent_s())));
    for l in &b.crosscheck {
        lines.push(style_check_line(l, pal));
    }
    let para = Paragraph::new(Text::from(lines))
        .style(pal.base())
        .wrap(Wrap { trim: false })
        .scroll((app.briefing_scroll, 0));
    f.render_widget(para, inner);
}

// ---------- Alerts ----------

fn draw_alerts(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else {
        draw_state(f, app, area, pal, hits);
        return;
    };
    if d.alerts.is_empty() {
        let inner = boxed(f, area, Some("ALERTS [0] // OFFICIAL FEEDS"), pal, true, hits, PanelKind::AlertsList);
        let mut lines = vec![
            Line::from(Span::styled("No active alerts for this location.", pal.bright_s())),
            Line::from(txt(format!("Feed: {}", if app.active_location().country_code.eq_ignore_ascii_case("CA") { "ECCC GeoMet (official)" } else if app.active_location().country_code.eq_ignore_ascii_case("US") { "NWS api.weather.gov (official)" } else { "no official alert feed for this country" }), pal.dim_s())),
        ];
        if let Some(n) = &d.alerts_note {
            lines.push(Line::from(txt(n.clone(), pal.base())));
        }
        f.render_widget(Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: true }), inner);
        return;
    }
    if area.width >= 100 {
        let cols = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).split(area);
        draw_alert_list(f, app, cols[0], pal, hits);
        draw_alert_detail(f, app, cols[1], pal, hits);
    } else {
        draw_alert_accordion(f, app, area, pal, hits);
    }
}

fn draw_alert_list(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let title = format!("ALERTS [{}] · OFFICIAL", d.alerts.len());
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::AlertsList);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let rows: Vec<(usize, String, bool)> = d
        .alerts
        .iter()
        .enumerate()
        .flat_map(|(i, a)| {
            let marker = if app.expanded_alerts.contains(&i) || app.selected_alert.unwrap_or(0) == i { "▼" } else { "▶" };
            let when = {
                let p = a.time_phrase(app.now_unix);
                if p.is_empty() { format!("exp {}", truncate_chars(&a.expires, 16)) } else { p }
            };
            vec![
                (i, format!("{marker} #{} [{}] {}", i + 1, a.severity.to_uppercase(), a.event), true),
                (i, format!("   {} · {} · {}", a.source, truncate_chars(&a.areas, 22), when), false),
            ]
        })
        .collect();
    let scroll = (app.alerts_scroll as usize).min(rows.len().saturating_sub(1));
    for r in 0..inner.height as usize {
        let Some((i, text, is_head)) = rows.get(scroll + r) else { break };
        let y = inner.y + r as u16;
        let style = if app.hover == Some(HitTarget::AlertRow(*i)) {
            pal.hover()
        } else if app.selected_alert.unwrap_or(0) == *i {
            if *is_head { pal.sel() } else { pal.base() }
        } else if *is_head {
            pal.base().add_modifier(Modifier::BOLD)
        } else {
            pal.dim_s()
        };
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(pad_line(text, inner.width as usize), style))).style(pal.base()),
            row,
        );
        hits.add(row, HitTarget::AlertRow(*i));
    }
}

fn draw_alert_detail(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    if d.alerts.is_empty() {
        return;
    }
    let idx = app.selected_alert.unwrap_or(0).min(d.alerts.len() - 1);
    let a = &d.alerts[idx];
    let title = format!("ALERT DETAIL [{}]", a.source.to_uppercase());
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::AlertDetail);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let meaning = crate::api::alerts::alert_meaning(a, app.units());
    let time_note = a.time_phrase(app.now_unix);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(Span::styled(a.event.to_uppercase(), pal.warn_s())),
        Line::from(vec![
            txt("RANK ", pal.dim_s()),
            txt(format!("#{}", idx + 1), pal.bright_s()),
            txt("  SEVERITY ", pal.dim_s()),
            txt(a.severity.to_uppercase(), severity_style(&a.severity, pal)),
            txt("  SOURCE ", pal.dim_s()),
            txt(a.source.clone(), pal.accent_s()),
        ]),
        Line::from(vec![txt("AREAS ", pal.dim_s()), txt(a.areas.clone(), pal.base())]),
        Line::from(vec![
            txt("EXPIRES ", pal.dim_s()),
            txt(a.expires.clone(), pal.base()),
            txt("  ENDS ", pal.dim_s()),
            txt(a.ends.clone(), pal.base()),
        ]),
    ];
    if !time_note.is_empty() {
        lines.push(Line::from(vec![txt("TIME ", pal.dim_s()), txt(time_note, pal.bright_s())]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(txt("WHAT IT MEANS FOR YOU", pal.accent_s())));
    lines.push(Line::from(Span::styled(meaning.clone(), pal.bright_s())));
    lines.push(Line::from(""));
    if !a.headline.is_empty() {
        lines.push(Line::from(Span::styled(a.headline.clone(), pal.bright_s())));
    }
    for l in a.description.lines() {
        lines.push(Line::from(Span::styled(l.trim().to_string(), pal.base())));
    }
    if !a.instruction.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(txt("INSTRUCTIONS", pal.accent_s())));
        for l in a.instruction.lines() {
            lines.push(Line::from(Span::styled(l.trim().to_string(), pal.base())));
        }
    }
    let para = Paragraph::new(Text::from(lines))
        .style(pal.base())
        .wrap(Wrap { trim: false })
        .scroll((app.alerts_scroll, 0));
    f.render_widget(para, inner);
}

fn draw_alert_accordion(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(d) = &app.data else { return };
    let title = format!("ALERTS [{}] · OFFICIAL", d.alerts.len());
    let inner = boxed(f, area, Some(&title), pal, false, hits, PanelKind::AlertsList);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let w = inner.width as usize;
    let mut rows: Vec<(usize, Line<'static>)> = Vec::new();
    for (i, a) in d.alerts.iter().enumerate() {
        let expanded = app.expanded_alerts.contains(&i);
        let marker = if expanded { "▼" } else { "▶" };
        rows.push((
            i,
            Line::from(vec![
                txt(format!("{marker} [{}] ", a.severity.to_uppercase()), severity_style(&a.severity, pal)),
                txt(a.event.clone(), pal.bright_s()),
            ]),
        ));
        rows.push((
            i,
            Line::from(Span::styled(
                format!("   {} · {} · exp {}", a.source, truncate_chars(&a.areas, 20), truncate_chars(&a.expires, 16)),
                pal.dim_s(),
            )),
        ));
        if expanded {
            let meaning = crate::api::alerts::alert_meaning(a, app.units());
            rows.push((i, Line::from(txt("   WHAT IT MEANS", pal.accent_s()))));
            for chunk in wrap_text(&meaning, w.saturating_sub(4)) {
                rows.push((i, Line::from(Span::styled(format!("    {chunk}"), pal.bright_s()))));
            }
            for l in a.description.lines() {
                for chunk in wrap_text(l.trim(), w.saturating_sub(4)) {
                    rows.push((i, Line::from(Span::styled(format!("    {chunk}"), pal.base()))));
                }
            }
            if !a.instruction.is_empty() {
                rows.push((i, Line::from(Span::styled("    INSTRUCTIONS", pal.accent_s()))));
                for l in a.instruction.lines() {
                    for chunk in wrap_text(l.trim(), w.saturating_sub(4)) {
                        rows.push((i, Line::from(Span::styled(format!("    {chunk}"), pal.base()))));
                    }
                }
            }
            rows.push((i, Line::from("")));
        }
    }
    let scroll = (app.alerts_scroll as usize).min(rows.len().saturating_sub(1));
    for r in 0..inner.height as usize {
        let Some((i, line)) = rows.get(scroll + r) else { break };
        let y = inner.y + r as u16;
        let row = Rect::new(inner.x, y, inner.width, 1);
        if app.hover == Some(HitTarget::AlertRow(*i)) {
            let content: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(pad_line(&content, inner.width as usize), pal.hover()))).style(pal.base()),
                row,
            );
        } else {
            f.render_widget(Paragraph::new(line.clone()).style(pal.base()), row);
        }
        hits.add(row, HitTarget::AlertRow(*i));
    }
}

fn wrap_text(s: &str, width: usize) -> Vec<String> {
    if width < 8 {
        return vec![s.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if cur.is_empty() {
            cur.push_str(word);
        } else if cur.chars().count() + 1 + word.chars().count() <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(std::mem::take(&mut cur));
            cur.push_str(word);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

// ---------- Help ----------

fn draw_help(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let inner = boxed(f, area, Some("HELP // FIELD MANUAL"), pal, false, hits, PanelKind::Help);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    let head = |lines: &mut Vec<Line<'static>>, s: &str| {
        lines.push(Line::from(Span::styled(s.to_string(), pal.accent_s())));
    };
    let body = |lines: &mut Vec<Line<'static>>, s: &str| {
        lines.push(Line::from(Span::styled(s.to_string(), pal.base())));
    };
    head(&mut lines, "KEYS");
    body(&mut lines, "  1-7 / Tab / Shift-Tab   DASH · RADAR · INTEL · ALERT · HELP · OUTLOOK · SOURCES");
    body(&mut lines, "  r refresh now · i auto refresh interval · l locations · n / p next / prev location");
    body(&mut lines, "  s location picker · u units (°C/°F · km/h/mph · mm/in) · m map · y radar layer");
    body(&mut lines, "  g radar range · f animation speed · e theme · d auto-detect location · t theme toggle");
    body(&mut lines, "  w my watch rules · x export view (text, HTML, or copy) · q / Ctrl-C quit");
    body(&mut lines, "  Dashboard: ↑↓ or wheel scroll hourly · ←→ select hour");
    body(&mut lines, "  Radar: arrows / hjkl pan · +/- zoom · space play/pause · , . step frames · c recenter · Home/End");
    body(&mut lines, "  Watch editor: Space/Enter on-off · +/- threshold · A add · X remove · Esc close");
    body(&mut lines, "  Lists: ↑↓ jk scroll · PgUp/PgDn · Enter expands the selected alert");
    lines.push(Line::from(""));
    head(&mut lines, "MOUSE");
    body(&mut lines, "  Left click: tabs, hours, days, alerts, location rows, dropdowns, radar cell pin, timeline tick");
    body(&mut lines, "  Right click: context menu on every panel (copy, export, origin, forecast, zoom, alerts, watch rules)");
    body(&mut lines, "  Controls strip: click or right-click a value to open its picker (LOC UNITS MAP LAYER RANGE SPEED REFRESH THEME)");
    body(&mut lines, "  Wheel: scroll lists · over the radar scope: zoom in / out · drag: pan the map");
    body(&mut lines, "  Radar timeline: click a frame tick to show that past or forecast frame (loop pauses)");
    body(&mut lines, "  My watch overlay: click a rule row to turn it on or off · click outside closes");
    body(&mut lines, "  Hover: highlights rows, tabs and radar cells (cursor readout in RADAR INFO)");
    body(&mut lines, "  Alert banner appears only when an official alert or a watch rule is active");
    lines.push(Line::from(""));
    head(&mut lines, "SOURCE POLICY (official first)");
    body(&mut lines, "  Official tier: ECCC citypage (GeoMet) for Canada, NWS api.weather.gov for the US,");
    body(&mut lines, "  ECCC GeoMet radar mosaic (rain + snow) where it covers the view, ECCC / NWS alerts,");
    body(&mut lines, "  ECCC AQHI observations for Canadian air quality.");
    body(&mut lines, "  Third-party tier: Open-Meteo forecast (always fetched for cross-check + fallback),");
    body(&mut lines, "  RainViewer radar (fallback + radar coverage cross-check).");
    body(&mut lines, "  Cache: one entry per source (forecast 10 min, alerts 5 min, AQHI 30 min, radar index 5 min).");
    body(&mut lines, "  Every panel title carries the source and tier badge, e.g. [ECCC·OFF] or [OPENMETEO·3P].");
    lines.push(Line::from(""));
    head(&mut lines, "AI CROSS-CHECK (rules compute, model narrates)");
    body(&mut lines, "  Compares official vs third-party per field: temp, feels like, wind speed/direction,");
    body(&mut lines, "  current precip, next-12h mean temp / rain / snow / precip chance / max gust, radar coverage.");
    body(&mut lines, "  Flags disagreements beyond thresholds, scores confidence (HIGH / MEDIUM / LOW) and");
    body(&mut lines, "  prefers official tier unless it is stale and the third party is fresh.");
    lines.push(Line::from(""));
    head(&mut lines, "WHAT YOU CAN SEE");
    body(&mut lines, "  DASH: current (dew point, pressure trend, visibility, UV, AQHI, sunrise/sunset, day length, moon),");
    body(&mut lines, "  hourly table, daily table, alerts, intel, sources. Alert banner only shows when something is active.");
    body(&mut lines, "  OUTLOOK (6): wind compass dial and 6 h turn, 24 h temp curve + precip chance bars, 7-day hi/lo range");
    body(&mut lines, "  bars with daily precip, 24 h and 7-day rain/snow totals, sun + moon + AQHI, yesterday comparison.");
    body(&mut lines, "  RADAR (2): real radar frames over a map (no moving sweep), timeline scrubber, zoom, pan, pin coordinates.");
    body(&mut lines, "  SOURCES (7): station/grid origin for each value, freshness, field-by-field differences and confidence.");
    body(&mut lines, "  ALERTS (4): ECCC/NWS alerts with severity, rank, end time and what each alert means for you.");
    lines.push(Line::from(""));
    head(&mut lines, "WATCH RULES (personal alerts)");
    body(&mut lines, "  Frost: temperature at or below a limit. Wind: wind or gust at or above a limit.");
    body(&mut lines, "  Rain/snow start: precipitation in the next N hours. Temp drop: fall of N °C within 12 h.");
    body(&mut lines, "  A hit shows in the banner and alerts strip, writes a line to notify.log in the cache folder,");
    body(&mut lines, "  and rings the terminal bell. Rules are saved in config.toml.");
    lines.push(Line::from(""));
    head(&mut lines, "EXPORT AND OFFLINE");
    body(&mut lines, "  x opens export: save a text or HTML snapshot to a folder you type, or copy the view (OSC 52).");
    body(&mut lines, "  Offline: the last good data stays on screen with its time marked CACHED. A failed refresh never");
    body(&mut lines, "  clears good data. Cached entries are kept on disk and reused when the network is down.");
    lines.push(Line::from(""));
    head(&mut lines, "CONFIG");
    body(&mut lines, "  theme = \"amber\" | \"green\" · official_first = true · mouse = true · refresh_secs = 600");
    body(&mut lines, "  map = \"off\" | \"coast\" | \"borders\" | \"full\" · radar_product = \"composite\" | \"rain\" | \"snow\"");
    body(&mut lines, "  anim_speed = \"slow\" | \"normal\" | \"fast\" · last_location, export_dir, watch rules");
    body(&mut lines, "  ~/.config/weather-tui/config.toml (--config or WEATHER_TUI_CONFIG to override)");
    let para = Paragraph::new(Text::from(lines))
        .style(pal.base())
        .wrap(Wrap { trim: false })
        .scroll((app.help_scroll, 0));
    f.render_widget(para, inner);
}

// ---------- Overlays ----------

fn draw_locations(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let n = app.config.locations.len() as u16;
    let h = (n + 4).clamp(6, area.height.saturating_sub(2).max(6));
    let w = 66.min(area.width.saturating_sub(4)).max(24);
    let rect = centered(area, w, h.min(area.height));
    f.render_widget(Clear, rect);
    let inner = boxed(f, rect, Some("LOCATIONS // SELECT"), pal, true, hits, PanelKind::Locations);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let list_h = inner.height.saturating_sub(1);
    for (i, loc) in app.config.locations.iter().enumerate() {
        if i as u16 >= list_h {
            break;
        }
        let y = inner.y + i as u16;
        let style = if i == app.picker_index {
            pal.sel()
        } else if app.hover == Some(HitTarget::LocationRow(i)) {
            pal.hover()
        } else {
            pal.base()
        };
        let marker = if i == app.loc_index { "▸" } else { " " };
        let home = if loc.home { "★" } else { " " };
        let label = format!("{marker}{home} {}. {:<24} {}", i + 1, truncate_chars(&loc.label(), 24), tactical::station_id(loc));
        let row = Rect::new(inner.x, y, inner.width, 1);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(pad_line(&label, inner.width as usize), style))).style(pal.base()),
            row,
        );
        hits.add(row, HitTarget::LocationRow(i));
    }
    if inner.height >= 2 {
        let hint = "Enter use · A add · D detect · X remove · R-click menu · Esc close";
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(truncate_chars(hint, inner.width as usize), pal.dim_s()))).style(pal.base()),
            Rect::new(inner.x, inner.bottom() - 1, inner.width, 1),
        );
    }
}

fn draw_input(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let (title, prompt, value, status): (&str, &str, String, String) = match app.mode {
        InputMode::AddLocation => (
            "ADD LOCATION",
            "Place name: ",
            app.add_query.clone(),
            if app.add_busy { format!("Searching {}…", spinner(app)) } else { "Enter confirm · Esc cancel".into() },
        ),
        InputMode::RenameLocation(_) => (
            "RENAME LOCATION",
            "New name: ",
            app.add_query.clone(),
            "Enter save · Esc cancel".into(),
        ),
        InputMode::ExportFolder => (
            if app.export_html { "EXPORT // HTML FILE" } else { "EXPORT // TEXT FILE" },
            "Folder: ",
            app.export_dir_input.clone(),
            "Enter saves the file · Esc cancels".into(),
        ),
        _ => return,
    };
    let w = 66.min(area.width.saturating_sub(4)).max(24);
    let h = 8.min(area.height.saturating_sub(2)).max(5);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    let inner = boxed(f, rect, Some(title), pal, true, hits, PanelKind::General);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let text = format!("{prompt}{value}█");
    let extra = if matches!(app.mode, InputMode::ExportFolder) {
        format!(
            "{}",
            if app.export_html { "Writes weather-<place>-<date>.html" } else { "Writes weather-<place>-<date>.txt" }
        )
    } else {
        String::new()
    };
    let lines = vec![
        Line::from(Span::styled(text, pal.bright_s())),
        Line::from(""),
        Line::from(Span::styled(status, pal.dim_s())),
        Line::from(Span::styled(extra, pal.dim_s())),
    ];
    f.render_widget(Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: false }), inner);
}

fn draw_point(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(p) = &app.point else { return };
    let w = 70.min(area.width.saturating_sub(4)).max(24);
    let h = 12.min(area.height.saturating_sub(2)).max(6);
    let rect = centered(area, w, h);
    f.render_widget(Clear, rect);
    let title = format!("POINT FORECAST // {}", p.label);
    let inner = boxed(f, rect, Some(&title), pal, true, hits, PanelKind::PointPopup);
    hits.add(rect, HitTarget::PointPopup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    match (&p.weather, p.source, &p.crosscheck) {
        (Some(wx), Some(src), Some(cc)) => {
            let c = &wx.current;
            lines.push(Line::from(vec![txt("SOURCE ", pal.dim_s()), txt(src.label(), pal.bright_s())]));
            lines.push(Line::from(vec![
                txt("XCHK ", pal.dim_s()),
                txt(format!("{} {}/100", cc.confidence.label(), cc.score), conf_style(cc.confidence, pal)),
                txt(format!(" · {}", truncate_chars(&cc.summary, 56)), pal.base()),
            ]));
            lines.push(Line::from(vec![
                txt(format!("{} {:.1}°C ", wmo::glyph(c.code, c.is_day), c.temp_c), pal.bright_s()),
                txt(wmo::describe(c.code).to_uppercase(), pal.bright_s()),
                txt(format!("  FEELS {:.1}°C", c.feels_c), pal.base()),
            ]));
            lines.push(Line::from(Span::styled(
                format!(
                    "WIND {} {:.0} km/h · GUST {} · PRECIP {:.1} mm · PRES {}",
                    compass(c.wind_dir_deg),
                    c.wind_kmh,
                    c.gust_kmh.map(|g| format!("{g:.0}")).unwrap_or_else(|| "-".into()),
                    c.precip_mm,
                    c.pressure_hpa.map(|v| format!("{v:.0} hPa")).unwrap_or_else(|| "-".into())
                ),
                pal.base(),
            )));
            let next: Vec<String> = wx
                .next_hours(4)
                .iter()
                .map(|h| format!("{} {:.0}°", h.time.format("%H:%M"), h.temp_c))
                .collect();
            if !next.is_empty() {
                lines.push(Line::from(vec![txt("NEXT ", pal.dim_s()), txt(next.join(" · "), pal.base())]));
            }
            for (s, e) in &p.source_errors {
                lines.push(Line::from(Span::styled(
                    format!("UNAVAILABLE {}: {}", s.tag(), truncate_chars(e, 42)),
                    pal.dim_s(),
                )));
            }
        }
        _ => {
            if let Some(e) = &p.error {
                lines.push(Line::from(Span::styled(format!("FAILED: {e}"), pal.warn_s())));
            } else {
                lines.push(Line::from(Span::styled(format!("ACQUIRING POINT FORECAST {}…", spinner(app)), pal.bright_s())));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("Esc / click outside closes · right-click copies", pal.dim_s())));
    f.render_widget(Paragraph::new(Text::from(lines)).style(pal.base()).wrap(Wrap { trim: false }), inner);
}

/// Controls strip under the banner: click (or right-click) a value to open its picker.
fn draw_controls(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    if area.height == 0 || area.width < 8 {
        return;
    }
    f.render_widget(Block::default().style(pal.base()), area);
    let loc = app.active_location();
    let mut used: u16 = 0;
    for kind in DropdownKind::ALL {
        let name = kind.control_name();
        let value = kind.value(&app.config, &loc.name, &app.radar.view);
        let text = format!(" {name} {value} ▾ ");
        let w = text.chars().count() as u16;
        if used + w > area.width {
            break;
        }
        let open = app.dropdown.as_ref().is_some_and(|d| d.kind == kind);
        let hovered = app.hover == Some(HitTarget::Dropdown(kind));
        let style = if open {
            pal.sel()
        } else if hovered {
            pal.hover()
        } else {
            pal.base()
        };
        let row = Rect::new(area.x + used, area.y, w, 1);
        f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(pal.base()), row);
        hits.add(row, HitTarget::Dropdown(kind));
        used += w;
        if used + 1 <= area.width && kind != DropdownKind::Theme {
            let sep = Rect::new(area.x + used, area.y, 1, 1);
            f.render_widget(Paragraph::new(Line::from(Span::styled("│", pal.dim_s()))).style(pal.base()), sep);
            used += 1;
        }
    }
}

fn draw_dropdown(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(dd) = &app.dropdown else { return };
    let items = dropdown::items(dd.kind, &app.config, app.loc_index, &app.radar.view);
    if items.is_empty() {
        return;
    }
    let title = format!("SELECT // {}", dd.kind.title());
    let body_w = items
        .iter()
        .map(|i| i.label.chars().count() + i.hint.chars().count() + 6)
        .max()
        .unwrap_or(12) as u16;
    let w = body_w.max(title.chars().count() as u16 + 8).min(area.width.saturating_sub(2)).max(18);
    let h = (items.len() as u16 + 2).min(area.height.saturating_sub(2)).max(3);
    let max_x = area.x + area.width.saturating_sub(w);
    let x = dd.x.min(max_x).max(area.x);
    let below = dd.y.saturating_add(1);
    let max_y = area.y + area.height.saturating_sub(h);
    let y = if below <= max_y { below } else { dd.y.saturating_sub(h).max(area.y) };
    let rect = Rect::new(x, y, w, h);
    f.render_widget(Clear, rect);
    let inner = boxed(f, rect, Some(&title), pal, true, hits, PanelKind::General);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    for (i, item) in items.iter().enumerate() {
        let ry = inner.y + i as u16;
        if ry >= inner.y + inner.height {
            break;
        }
        let selected = i == dd.selected;
        let hovered = app.hover == Some(HitTarget::DropdownItem(dd.kind, i));
        let style = if selected {
            pal.sel()
        } else if hovered {
            pal.hover()
        } else {
            pal.base()
        };
        let marker = if selected { "▸" } else { " " };
        let check = if item.checked { "●" } else { " " };
        let raw = if item.hint.is_empty() {
            format!(" {marker}{check} {} ", item.label)
        } else {
            format!(" {marker}{check} {}  · {} ", item.label, item.hint)
        };
        let text = pad_line(&raw, inner.width as usize);
        let row = Rect::new(inner.x, ry, inner.width, 1);
        f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(pal.base()), row);
        hits.add(row, HitTarget::DropdownItem(dd.kind, i));
    }
}

fn draw_menu(f: &mut Frame, app: &App, area: Rect, pal: &Palette, hits: &mut HitMap) {
    let Some(menu) = &app.menu else { return };
    let max_item = menu.items.iter().map(|i| i.label.chars().count()).max().unwrap_or(8) as u16 + 5;
    let title_w = menu.title.chars().count() as u16 + 24;
    let w = max_item.max(title_w).min(area.width.saturating_sub(2)).max(16);
    let h = (menu.items.len() as u16 + 2).min(area.height).max(3);
    let max_x = area.x + area.width.saturating_sub(w);
    let max_y = area.y + area.height.saturating_sub(h);
    let x = menu.x.min(max_x).max(area.x);
    let y = menu.y.min(max_y).max(area.y);
    let rect = Rect::new(x, y, w, h);
    f.render_widget(Clear, rect);
    let title = format!("CONTEXT MENU // {}", menu.title);
    let inner = boxed(f, rect, Some(&title), pal, true, hits, PanelKind::General);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    for (i, item) in menu.items.iter().enumerate() {
        let ry = inner.y + i as u16;
        if ry >= inner.y + inner.height {
            break;
        }
        let selected = i == menu.selected;
        let hovered = app.hover == Some(HitTarget::MenuItem(i));
        let style = if selected {
            pal.sel()
        } else if hovered {
            pal.hover()
        } else {
            pal.base()
        };
        let text = pad_line(&format!(" {}{} ", if selected { "▸" } else { " " }, item.label), inner.width as usize);
        let row = Rect::new(inner.x, ry, inner.width, 1);
        f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))).style(pal.base()), row);
        hits.add(row, HitTarget::MenuItem(i));
    }
}

/// Plain-text radar picture for `--print` mode (one row per grid row).
pub fn radar_lines(
    _app: &App,
    frame: &radar::SampledFrame,
    avail_w: usize,
    avail_h: usize,
    _loc_lat: f64,
    _loc_lon: f64,
) -> Vec<Line<'static>> {
    let cols = frame.cols;
    let rows = frame.rows;
    let w = avail_w.min(cols);
    let h = avail_h.min(rows);
    let col0 = (cols - w) / 2;
    let row0 = (rows - h) / 2;
    let mut out = Vec::with_capacity(h);
    for r in 0..h {
        let mut s = String::new();
        for c in 0..w {
            let lvl = frame.cell_level(col0 + c, row0 + r);
            s.push(match lvl {
                0 => ' ',
                1 => '░',
                2 => '▒',
                3 => '▓',
                _ => '█',
            });
        }
        out.push(Line::from(s));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::alerts::{Alert, AlertsResult};
    use crate::api::open_meteo::{parse_forecast, RawForecast, WeatherData};
    use crate::app::{Action, LoadState, MenuAction, PointForecast};
    use crate::dropdown::DropdownKind;
use crate::config::{AnimSpeed, Config, MapSetting, RadarProduct, SavedLocation, ThemeSetting, UnitsSetting};
    use crate::crosscheck::compare_radar_coverage;
    use crate::sources::{ChainResult, ForecastSource, SourceId};
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;

    fn sample_weather() -> WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        let mut w = parse_forecast(&raw, 12_345).unwrap();
        // Fixture stands in for freshly fetched data at its observation time.
        w.fetched_at = w.now_unix();
        w
    }

    fn sample_alert() -> Alert {
        Alert {
            source: "ECCC".into(),
            event: "Snowfall Warning".into(),
            severity: "severe".into(),
            areas: "Winnipeg".into(),
            headline: "Snowfall - Winnipeg".into(),
            description: "Snowfall with total amounts of 15 to 25 cm. Rapidly accumulating snow could make travel difficult.".into(),
            instruction: "Consider postponing non-essential travel.".into(),
            expires: "2026-12-24T18:00:00Z".into(),
            ends: "2026-12-25T12:00:00Z".into(),
        }
    }

    /// 96x26 frame with an echo band around the centre-right and empty elsewhere.
    fn sample_frame() -> radar::SampledFrame {
        let view = radar::RadarView::new(49.8951, -97.1384, 2);
        let cols = GRID_COLS;
        let rows = GRID_ROWS;
        let mut segs = vec![None; rows * 2 * cols];
        let mut levels = vec![0u8; rows * 2 * cols];
        for row in 10..14 {
            for col in 52..62 {
                for seg in 0..2 {
                    let idx = (row * 2 + seg) * cols + col;
                    segs[idx] = Some([0, 210, 90, 255]);
                    levels[idx] = 2;
                }
            }
        }
        radar::SampledFrame {
            time: 1_798_110_000,
            is_forecast: false,
            cols,
            rows,
            segs,
            levels,
            kinds: vec![0u8; cols * rows * 2],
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
        let _ = app.take_actions();
        let weather = sample_weather();
        let loc_key = app.active_location().key();
        let seq = app.seq;
        let chain = ChainResult {
            sources: vec![
                ForecastSource { source: SourceId::EcccCitypage.info(), data: weather.clone(), stale: false },
                ForecastSource { source: SourceId::OpenMeteo.info(), data: weather.clone(), stale: false },
            ],
            errors: vec![],
        };
        let alerts = AlertsResult { alerts: vec![sample_alert()], note: None };
        app.apply_refreshed(loc_key.clone(), seq, Ok(chain), Ok((alerts, false)));
        if with_radar {
            let view = app.radar.view;
            let ready = crate::app::RadarReady {
                frames: vec![sample_frame()],
                source: SourceId::EcccRadar.info(),
                xcheck: Some(compare_radar_coverage(3.0, 4.0)),
            };
            app.apply_radar(loc_key, view, Ok(ready));
        }
        let _ = app.take_actions();
        app.load_state = LoadState::Ready;
        app.set_tab(tab);
        app.status.clear();
        app.now_unix = 1_798_111_925;
        app
    }

    fn render_buf(app: &mut App, w: u16, h: u16) -> Buffer {
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        terminal.backend().buffer().clone()
    }

    fn buf_lines(buf: &Buffer) -> Vec<String> {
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

    fn render(app: &mut App, w: u16, h: u16) -> Vec<String> {
        buf_lines(&render_buf(app, w, h))
    }

    fn joined(lines: &[String]) -> String {
        lines.join("\n")
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE }
    }

    /// Scan the hit map for a screen cell whose topmost target is `target`.
    fn point_for(app: &App, target: &HitTarget) -> (u16, u16) {
        let rect = app.hits.rect_of(target).unwrap_or_else(|| panic!("target not in hit map: {target:?}"));
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if app.hits.hit(x, y).as_ref() == Some(target) {
                    return (x, y);
                }
            }
        }
        panic!("no clickable cell for {target:?} in {rect:?}");
    }

    fn click(app: &mut App, target: &HitTarget) {
        let (x, y) = point_for(app, target);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
    }

    fn right_click(app: &mut App, target: &HitTarget) {
        let (x, y) = point_for(app, target);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), x, y));
    }

    fn find_cell(buf: &Buffer, sym: &str) -> Option<(u16, u16)> {
        let area = buf.area;
        for y in 0..area.height {
            for x in 0..area.width {
                if let Some(c) = buf.cell((x, y)) {
                    if c.symbol() == sym {
                        return Some((x, y));
                    }
                }
            }
        }
        None
    }

    #[test]
    fn wide_dashboard_shows_tactical_console_and_sources() {
        let mut app = test_app(Tab::Dashboard, false);
        let text = joined(&render(&mut app, 140, 42));
        for needle in [
            "NORAD//WX FIELD CONSOLE",
            "STN",
            "CA-WIN-",
            "GRID",
            "EN19kv",
            "UTC ",
            "LOCAL ",
            "1:DASH",
            "2:RADAR",
            "3:INTEL",
            "4:ALERT",
            "5:HELP",
            "CURRENT [ECCC·OFF]",
            "HOURLY 12H [ECCC·OFF]",
            "DAILY [ECCC·OFF]",
            "SOURCES // CROSS-CHECK [HIGH 100/100]",
            "ECCC·OFF",
            "OPENMETEO·3P",
            "PREF ECCC·OFF",
            "Snowfall Warning",
            "!! SEVERE // SNOWFALL WARNING",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // Alert banner flashes on the tick parity.
        app.spinner = 0;
        let a = render_buf(&mut app, 140, 42);
        let banner = app.hits.rect_of(&HitTarget::Panel(PanelKind::Banner)).unwrap();
        let pal = theme::palette(ThemeSetting::Amber);
        assert_eq!(a.cell((banner.x, banner.y)).unwrap().bg, pal.alert_bg);
        app.spinner = 1;
        let b = render_buf(&mut app, 140, 42);
        assert_eq!(b.cell((banner.x, banner.y)).unwrap().bg, pal.black);
    }

    #[test]
    fn theme_changes_screen_colours_and_t_key_toggles() {
        let mut app = test_app(Tab::Dashboard, false);
        let amber_buf = render_buf(&mut app, 120, 36);
        let amber = theme::palette(ThemeSetting::Amber);
        assert!(amber_buf.content.iter().any(|c| c.fg == amber.fg), "amber fg not used");
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert_eq!(app.config.theme, ThemeSetting::Green);
        let green_buf = render_buf(&mut app, 120, 36);
        let green = theme::palette(ThemeSetting::Green);
        assert!(green_buf.content.iter().any(|c| c.fg == green.fg), "green fg not used");
        assert!(!green_buf.content.iter().any(|c| c.fg == amber.fg), "amber leaked into green theme");
        assert!(joined(&buf_lines(&green_buf)).contains("THEME GREEN"));
    }

    #[test]
    fn all_tabs_render_at_five_terminal_sizes() {
        let sizes = [(140u16, 42u16), (100, 30), (80, 24), (60, 20), (40, 12)];
        for (w, h) in sizes {
            for tab in Tab::ALL {
                let mut app = test_app(tab, true);
                let lines = render(&mut app, w, h);
                assert_eq!(lines.len(), h as usize, "row count at {w}x{h} {tab:?}");
                let text = joined(&lines);
                assert!(text.trim().len() > 20, "blank screen at {w}x{h} {tab:?}");
                assert!(text.contains("NORAD//WX"), "header missing at {w}x{h} {tab:?}:\n{text}");
                assert!(!text.contains("panicked"), "panic text at {w}x{h} {tab:?}");
            }
        }
        // Layout specifics: wide two-column dashboard keeps sources panel; tiny keeps current.
        let mut wide = test_app(Tab::Dashboard, false);
        let t = joined(&render(&mut wide, 140, 42));
        assert!(t.contains("INTEL [RULES]"));
        assert!(t.contains("SOURCES // CROSS-CHECK"));
        let mut small = test_app(Tab::Dashboard, false);
        let t = joined(&render(&mut small, 40, 12));
        assert!(t.contains("CURRENT [ECCC·OFF]"), "{t}");
        assert!(t.contains("1:DSH"), "{t}");
        // Medium dashboard (100x30) stacks current, hourly and daily.
        let mut med = test_app(Tab::Dashboard, false);
        let t = joined(&render(&mut med, 100, 30));
        assert!(t.contains("CURRENT [ECCC·OFF]"), "{t}");
        assert!(t.contains("HOURLY 12H [ECCC·OFF]"), "{t}");
        assert!(t.contains("DAILY [ECCC·OFF]"), "{t}");
    }

    #[test]
    fn loading_and_error_states_are_visible() {
        let mut app = test_app(Tab::Dashboard, false);
        app.data = None;
        app.load_state = LoadState::Error("network unreachable".into());
        let t = joined(&render(&mut app, 100, 30));
        assert!(t.contains("SIGNAL LOST"), "{t}");
        assert!(t.contains("network unreachable"), "{t}");
        app.load_state = LoadState::Loading;
        let t = joined(&render(&mut app, 100, 30));
        assert!(t.contains("ACQUIRING DATA"), "{t}");
        assert!(t.contains("Loading weather for Winnipeg"), "{t}");
    }

    #[test]
    fn radar_scope_draws_rings_bearings_sweep_and_markers() {
        let mut app = test_app(Tab::Radar, true);
        app.sweep_deg = 90;
        app.spinner = 0;
        let buf = render_buf(&mut app, 140, 42);
        let text = joined(&buf_lines(&buf));
        for needle in [
            "RADAR SCOPE [GEOMET·OFF]",
            "RADAR INFO",
            "SOURCE ECCC GeoMet radar composite",
            "CROSS-CHECK [XCHK HIGH 100/100]",
            "LEGEND",
            "◉",
            "·",
            "E",
            "W",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // N/E/S/W sit on the panel border; bearing ticks replace part of the top border.
        assert!(text.contains("┬"), "no bearing ticks on the scope border");
        // No ticking sweep animation: the radar shows real frames over the map only.
        assert!(!app.config.sweep, "sweep must be off by default");
        app.sweep_deg = 123;
        app.on_tick(5_000_000);
        assert_eq!(app.sweep_deg, 0, "tick must not rotate a sweep line");
        // The location marker is drawn on empty scope cells.
        assert!(find_cell(&buf, "◉").is_some());
        // Grid geometry matches the hit map: centre cell is clickable.
        let geom = app.radar_geom.expect("radar geometry recorded");
        assert_eq!(geom.grid_at(geom.x + geom.w / 2, geom.y + geom.h / 2), Some((geom.col0 + (geom.w as usize) / 2, geom.row0 + (geom.h as usize) / 2)));
    }

    #[test]
    fn radar_scope_draws_map_legend_scale_and_snow_colours() {
        let mut app = test_app(Tab::Radar, true);
        let buf = render_buf(&mut app, 140, 42);
        let text = joined(&buf_lines(&buf));
        for needle in [
            "LAYER  COMPOSITE",
            "MAP FULL",
            "Natural Earth",
            "SCALE",
            "1 cell = 2.50 km",
            "ring 60 km",
            "LEGEND",
            "RAIN   █",
            "SNOW   █",
            "<20",
            "20-30",
            "50+",
            "Winnipeg",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        // Map underlay: city marker in the dim city colour.
        let city = Color::Rgb(208, 172, 102);
        assert!(buf.content.iter().any(|c| c.symbol() == "•" && c.fg == city), "city marker missing with map style Full");
        // Rain level 2 echo uses the bright legend colour (echo above the map).
        let rain2 = Color::Rgb(0, 220, 110);
        assert!(buf.content.iter().any(|c| c.symbol() == "▀" && c.fg == rain2), "rain level 2 echo should use the legend colour");
        // Snow cells use the snow ramp, distinct from rain.
        for i in 0..app.radar.frames[0].kinds.len() {
            if app.radar.frames[0].levels[i] > 0 {
                app.radar.frames[0].kinds[i] = radar::KIND_SNOW;
            }
        }
        let buf = render_buf(&mut app, 140, 42);
        let snow2 = Color::Rgb(120, 222, 250);
        assert!(buf.content.iter().any(|c| c.symbol() == "▀" && c.fg == snow2), "snow echo should use the snow colour ramp");
        assert!(!buf.content.iter().any(|c| c.symbol() == "▀" && c.fg == rain2), "snow frame must not use rain colours");
        // Map Off: no city markers, echo still drawn.
        app.config.map = crate::config::MapSetting::Off;
        let buf = render_buf(&mut app, 140, 42);
        assert!(!buf.content.iter().any(|c| c.symbol() == "•" && c.fg == city), "map Off must not draw city markers");
        assert!(buf.content.iter().any(|c| c.symbol() == "▀" && c.fg == snow2), "echo must still draw with map Off");
    }

    #[test]
    fn radar_scope_draws_roads_and_hillshade_under_echo() {
        let mut app = test_app(Tab::Radar, true);
        let buf = render_buf(&mut app, 140, 42);
        let text = joined(&buf_lines(&buf));
        assert!(text.contains("ETOPO"), "radar info should name ETOPO relief: {text}");
        let road = Color::Rgb(124, 98, 58);
        assert!(
            buf.content.iter().any(|c| matches!(c.symbol(), "─" | "│" | "╱" | "╲") && c.fg == road),
            "Winnipeg radar scope should show roads in the dim road colour"
        );
        // Move the scope to the Colorado foothills: dim hillshade glyphs appear.
        let hills = crate::radar::RadarView::new(39.8, -105.5, 2);
        app.radar.view = hills;
        for fr in &mut app.radar.frames {
            fr.view = hills;
        }
        app.map_cache = None;
        let buf = render_buf(&mut app, 140, 42);
        let relief = Color::Rgb(74, 90, 76);
        assert!(
            buf.content.iter().any(|c| matches!(c.symbol(), "░" | "▒" | "▓") && c.fg == relief),
            "mountain view should show hillshade cells"
        );
        // Echo still uses its bright legend colours above the map.
        assert!(buf.content.iter().any(|c| c.symbol() == "▀"), "echo should still draw over the improved underlay");
    }

    #[test]
    fn radar_click_pins_cell_and_shows_cell_readout() {
        let mut app = test_app(Tab::Radar, true);
        let _ = render(&mut app, 140, 42);
        let geom = app.radar_geom.unwrap();
        let target = HitTarget::RadarCell { col: geom.col0 + (geom.w as usize) / 2 + 4, row: geom.row0 + (geom.h as usize) / 2 };
        let (x, y) = point_for(&app, &target);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), x, y));
        assert!(app.radar_pin.is_some(), "click on radar must pin a point");
        assert!(app.status.contains("PIN "), "status: {}", app.status);
        let (lat, lon) = app.radar_pin.unwrap();
        assert!(lat > 49.0 && lat < 51.0 && lon > -99.0 && lon < -95.0, "pin {lat},{lon}");
        let buf = render_buf(&mut app, 140, 42);
        let text = joined(&buf_lines(&buf));
        assert!(find_cell(&buf, "◆").is_some(), "pin marker not drawn");
        assert!(text.contains("PIN    49."), "pin readout missing:\n{text}");
        // Hover shows the cursor readout in RADAR INFO.
        let (hx, hy) = (x + 1, y);
        app.handle_mouse(mouse(MouseEventKind::Moved, hx, hy));
        assert!(matches!(app.hover, Some(HitTarget::RadarCell { .. })));
        let buf = render_buf(&mut app, 140, 42);
        let text = joined(&buf_lines(&buf));
        assert!(text.contains("CURSOR "), "cursor readout missing:\n{text}");
        assert!(find_cell(&buf, "┼").is_some(), "hover cursor not drawn");
    }

    #[test]
    fn radar_wheel_zooms_and_drag_pans() {
        let mut app = test_app(Tab::Radar, true);
        let _ = render(&mut app, 140, 42);
        let geom = app.radar_geom.unwrap();
        let (x, y) = (geom.x + geom.w / 2, geom.y + geom.h / 2);
        assert_eq!(app.radar.view.zoom, 2);
        app.handle_mouse(mouse(MouseEventKind::ScrollUp, x, y));
        assert_eq!(app.radar.view.zoom, 3, "wheel up must zoom in over the radar");
        app.handle_mouse(mouse(MouseEventKind::ScrollDown, x, y));
        assert_eq!(app.radar.view.zoom, 2, "wheel down must zoom out over the radar");

        // Wheel outside the radar scrolls lists instead of zooming.
        let mut dash = test_app(Tab::Dashboard, false);
        let _ = render(&mut dash, 140, 42);
        let (hx, hy) = point_for(&dash, &HitTarget::Panel(PanelKind::Hourly));
        dash.handle_mouse(mouse(MouseEventKind::ScrollDown, hx, hy));
        assert!(dash.hourly_scroll > 0, "wheel on the hourly panel must scroll it");
        assert_eq!(dash.radar.view.zoom, 2);

        // Drag on the scope pans the view (only after release the frames reload).
        let _ = render(&mut app, 140, 42);
        let (cx, cy) = (geom.x + geom.w / 2, geom.y + geom.h / 2);
        let before = app.radar.view;
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), cx, cy));
        let _ = app.take_actions();
        app.handle_mouse(mouse(MouseEventKind::Drag(MouseButton::Left), cx + 4, cy + 2));
        app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), cx + 4, cy + 2));
        let after = app.radar.view;
        assert!((after.center_lon - before.center_lon) < 0.0, "dragging right must move the view west: {:?} -> {:?}", before, after);
        assert!((after.center_lat - before.center_lat) > 0.0, "dragging down must move the view north");
        assert!(app.status.contains("Radar panned"), "status: {}", app.status);
        assert!(matches!(app.take_actions().iter().any(|a| matches!(a, Action::Radar(_))), true));
        assert!(app.radar.frames.is_empty(), "frames are invalidated after the drag");
    }

    #[test]
    fn mouse_clicks_tabs_hours_days_and_alerts() {
        // Tabs.
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Tab(Tab::Radar));
        assert_eq!(app.tab, Tab::Radar);
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Tab(Tab::Dashboard));
        assert_eq!(app.tab, Tab::Dashboard);

        // Hour and day rows.
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Hour(2));
        assert_eq!(app.selected_hour, 2);
        assert!(app.status.contains("Hour selected"), "{}", app.status);
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Day(1));
        assert_eq!(app.selected_day, 1);

        // Alert rows: left click toggles expansion, right click opens the alert menu.
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::AlertRow(0));
        assert!(app.expanded_alerts.contains(&0));
        assert_eq!(app.selected_alert, Some(0));
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::AlertRow(0));
        let menu = app.menu.as_ref().expect("alert context menu");
        assert_eq!(menu.title, "ALERT 1");
        assert!(menu.items.iter().any(|i| i.label.contains("Expand / collapse alert")));
        assert!(menu.items.iter().any(|i| i.label.contains("Copy alert")));
    }

    #[test]
    fn right_click_opens_context_menu_on_every_panel() {
        // Dashboard panels.
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        for kind in [
            PanelKind::Header,
            PanelKind::Banner,
            PanelKind::Current,
            PanelKind::Hourly,
            PanelKind::Daily,
            PanelKind::AlertsStrip,
            PanelKind::Intel,
            PanelKind::Sources,
            PanelKind::Status,
        ] {
            right_click(&mut app, &HitTarget::Panel(kind));
            let m = app.menu.as_ref().unwrap_or_else(|| panic!("no menu for {kind:?}"));
            assert!(!m.items.is_empty(), "empty menu for {kind:?}");
            assert!(matches!(m.items[0].action, MenuAction::Refresh | MenuAction::Tab(_) | MenuAction::Copy(_) | MenuAction::OpenAlert(_) | MenuAction::OpenLocations), "menu for {kind:?}: {:?}", m.items[0].label);
            app.menu = None;
        }
        // Tabs, hour and day rows, locations button.
        for target in [HitTarget::Tab(Tab::Help), HitTarget::Hour(0), HitTarget::Day(0), HitTarget::Panel(PanelKind::Locations)] {
            if app.hits.rect_of(&target).is_some() {
                right_click(&mut app, &target);
                assert!(app.menu.is_some(), "no menu for {target:?}");
                app.menu = None;
            }
        }
        // Radar panels and radar cell.
        let mut app = test_app(Tab::Radar, true);
        let _ = render(&mut app, 140, 42);
        for target in [
            HitTarget::Panel(PanelKind::RadarScope),
            HitTarget::Panel(PanelKind::RadarInfo),
            HitTarget::Panel(PanelKind::CrossCheck),
            HitTarget::RadarCell { col: 30, row: 8 },
        ] {
            right_click(&mut app, &target);
            let m = app.menu.as_ref().unwrap_or_else(|| panic!("no menu for {target:?}"));
            assert!(!m.items.is_empty());
            app.menu = None;
        }
        // Briefing, alerts, help tabs.
        for (tab, target) in [
            (Tab::Briefing, HitTarget::Panel(PanelKind::Briefing)),
            (Tab::Briefing, HitTarget::Panel(PanelKind::CrossCheck)),
            (Tab::Briefing, HitTarget::Panel(PanelKind::Sources)),
            (Tab::Alerts, HitTarget::Panel(PanelKind::AlertsList)),
            (Tab::Alerts, HitTarget::Panel(PanelKind::AlertDetail)),
            (Tab::Alerts, HitTarget::AlertRow(0)),
            (Tab::Help, HitTarget::Panel(PanelKind::Help)),
        ] {
            let mut app = test_app(tab, false);
            let _ = render(&mut app, 140, 42);
            right_click(&mut app, &target);
            assert!(app.menu.is_some(), "no menu for {tab:?} {target:?}");
            app.menu = None;
        }
        // Narrow single-pane alerts tab still offers the accordion menu.
        let mut app = test_app(Tab::Alerts, false);
        let _ = render(&mut app, 60, 20);
        right_click(&mut app, &HitTarget::AlertRow(0));
        assert!(app.menu.is_some());
    }

    #[test]
    fn radar_context_menu_actions_work() {
        let mut app = test_app(Tab::Radar, true);
        let _ = render(&mut app, 140, 42);
        let cell = HitTarget::RadarCell { col: 55, row: 11 };
        right_click(&mut app, &cell);
        let menu = app.menu.clone().expect("radar menu");
        assert!(menu.title.starts_with("RADAR POINT 49."), "{}", menu.title);
        let labels: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(
            &labels[..5],
            &["Set as radar origin", "Forecast at this point", "Copy raw cell value", "Copy coordinates", "Recenter on location"]
        );

        // "Forecast at this point" (item 1) opens the popup and asks the worker.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.menu.is_none());
        let pf = app.point.as_ref().expect("point popup");
        assert!(pf.loading);
        let acts = app.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::PointForecast { .. })), "{acts:?}");

        // Copy raw cell value copies a readout with the cell level and source.
        app.point = None;
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &cell);
        // Use keyboard: third item = "Copy raw cell value".
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let copied = app
            .take_actions()
            .into_iter()
            .find_map(|a| if let Action::CopyText(t) = a { Some(t) } else { None })
            .expect("copy action");
        assert!(copied.contains("PIN ") && copied.contains("level 2 (light to moderate)") && copied.contains("ECCC GeoMet radar composite"), "{copied}");
        assert!(copied.contains("49.") && copied.contains("96."), "{copied}");

        // "Set as radar origin" recenters the view on the clicked cell.
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &cell);
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.radar_pin.is_some());
        assert!((app.radar.view.center_lat - 50.0).abs() < 1.0, "center {:?}", app.radar.view);
        assert!(app.status.contains("Origin set"), "{}", app.status);

        // Menu closes on Esc and on a left click outside.
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &cell);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.menu.is_none());
        right_click(&mut app, &cell);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0));
        assert!(app.menu.is_none());
    }

    #[test]
    fn point_forecast_popup_renders_and_closes() {
        let mut app = test_app(Tab::Radar, true);
        let weather = sample_weather();
        let chain = ChainResult {
            sources: vec![
                ForecastSource { source: SourceId::EcccCitypage.info(), data: weather.clone(), stale: false },
                ForecastSource { source: SourceId::OpenMeteo.info(), data: weather, stale: false },
            ],
            errors: vec![],
        };
        app.point = Some(PointForecast {
            lat: 49.9,
            lon: -97.1,
            label: "49.90N 97.10W".into(),
            loading: true,
            source: None,
            weather: None,
            crosscheck: None,
            error: None,
            source_errors: vec![],
        });
        let t = joined(&render(&mut app, 120, 36));
        assert!(t.contains("POINT FORECAST // 49.90N 97.10W"), "{t}");
        assert!(t.contains("ACQUIRING POINT FORECAST"), "{t}");
        app.apply_point_forecast(49.9, -97.1, Ok(chain));
        let buf = render_buf(&mut app, 120, 36);
        let t = joined(&buf_lines(&buf));
        assert!(t.contains("SOURCE ECCC citypage (GeoMet) [OFFICIAL]"), "{t}");
        assert!(t.contains("XCHK HIGH 100/100"), "{t}");
        assert!(t.contains("Esc / click outside closes"), "{t}");
        // Clicking outside closes it; clicking inside keeps it open.
        let rect = app.hits.rect_of(&HitTarget::PointPopup).unwrap();
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), rect.x + 2, rect.y + 2));
        assert!(app.point.is_some());
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 0, 1));
        assert!(app.point.is_none());
    }

    #[test]
    fn hover_highlights_hour_row() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        let (x, y) = point_for(&app, &HitTarget::Hour(1));
        app.handle_mouse(mouse(MouseEventKind::Moved, x, y));
        assert_eq!(app.hover, Some(HitTarget::Hour(1)));
        let buf = render_buf(&mut app, 140, 42);
        let pal = theme::palette(ThemeSetting::Amber);
        let cell = buf.cell((x, y)).unwrap();
        assert_eq!(cell.fg, pal.accent, "hovered row uses the accent colour");
        assert_eq!(cell.bg, pal.sel_bg, "hovered row uses the selection background");
        // Leaving the row clears the hover.
        app.handle_mouse(mouse(MouseEventKind::Moved, 0, 0));
        assert_eq!(app.hover, Some(HitTarget::Panel(PanelKind::Header)));
    }

    #[test]
    fn location_picker_mouse_switch_rename_remove_add() {
        let mut app = test_app(Tab::Dashboard, false);
        app.config.locations.push(crate::config::SavedLocation {
            name: "Fargo".into(),
            region: "North Dakota".into(),
            country: "United States".into(),
            country_code: "US".into(),
            latitude: 46.8772,
            longitude: -96.7898,
            timezone: "America/Chicago".into(),
            home: false,
        });
        // Click the location name in the header to open the picker.
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Panel(PanelKind::Locations));
        assert_eq!(app.mode, InputMode::LocationPicker);
        let _ = render(&mut app, 140, 42);
        assert!(joined(&render(&mut app, 140, 42)).contains("LOCATIONS // SELECT"));
        // Right-click row 2: switch / rename / remove / add.
        right_click(&mut app, &HitTarget::LocationRow(1));
        let menu = app.menu.clone().expect("location menu");
        assert_eq!(menu.title, "LOCATION 2");
        let labels: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(&labels[..], &["Switch to location", "Rename location…", "Remove location", "Add location…", "Detect location (auto)"]);
        // Rename (item 1): input mode, type, Enter saves.
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.mode, InputMode::RenameLocation(1)), "{:?}", app.mode);
        assert_eq!(app.add_query, "Fargo");
        let _ = app.take_actions();
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE));
        let t = joined(&render(&mut app, 120, 36));
        assert!(t.contains("RENAME LOCATION"), "{t}");
        assert!(t.contains("FaX"), "{t}");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.mode, InputMode::Normal);
        assert_eq!(app.config.locations[1].name, "FaX");
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveConfig)));

        // Switch via left click on a picker row.
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::LocationRow(1));
        assert_eq!(app.loc_index, 1);
        assert_eq!(app.mode, InputMode::Normal);
        assert_eq!(app.active_location().region, "North Dakota");

        // Remove the first location through the picker context menu (item 2).
        app.set_location(0);
        app.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::LocationRow(0));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.config.locations.len(), 1);
        assert_eq!(app.config.locations[0].name, "FaX");

        // Adding the last remaining location is refused.
        app.mode = InputMode::LocationPicker;
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::LocationRow(0));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.config.locations.len(), 1);
        assert!(app.status.contains("Cannot remove the last saved location"), "{}", app.status);

        // Add location opens the input box (item 3).
        app.mode = InputMode::LocationPicker;
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::LocationRow(0));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.mode, InputMode::AddLocation);
        let t = joined(&render(&mut app, 120, 36));
        assert!(t.contains("ADD LOCATION"), "{t}");
    }

    #[test]
    fn context_menu_stays_on_screen_and_hover_selects_item() {
        let mut app = test_app(Tab::Radar, true);
        let _ = render(&mut app, 60, 20);
        // Right-click at the bottom-right corner: the menu must be clamped on screen.
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Right), 58, 18));
        assert!(app.menu.is_some());
        let _ = render(&mut app, 60, 20);
        let rect = app.hits.rect_of(&HitTarget::MenuItem(0)).expect("menu items are clickable");
        assert!(rect.y < 20 && rect.right() <= 60, "menu off screen: {rect:?}");
        // Hovering item 2 selects it; a left click runs that item ("Toggle loop").
        let (x, y) = point_for(&app, &HitTarget::MenuItem(2));
        app.handle_mouse(mouse(MouseEventKind::Moved, x, y));
        assert_eq!(app.menu.as_ref().unwrap().selected, 2, "hover selects menu item");
        let buf = render_buf(&mut app, 60, 20);
        let t = joined(&buf_lines(&buf));
        assert!(t.contains("CONTEXT MENU // RADAR INFO"), "{t}");
        assert!(app.radar.playing);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        assert!(app.menu.is_none(), "click on a menu item closes the menu");
        assert!(!app.radar.playing, "clicking 'Toggle loop' must run that action");
        // A second right click on the scope below the title opens the point menu and
        // hovering item 2 then clicking it copies the raw cell value.
        let _ = render(&mut app, 140, 42);
        let cell = HitTarget::RadarCell { col: 55, row: 11 };
        right_click(&mut app, &cell);
        let _ = render(&mut app, 140, 42);
        let (x, y) = point_for(&app, &HitTarget::MenuItem(2));
        app.handle_mouse(mouse(MouseEventKind::Moved, x, y));
        assert_eq!(app.menu.as_ref().unwrap().selected, 2);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        let acts = app.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::CopyText(t) if t.contains("PIN "))), "{acts:?}");
    }

    #[test]
    fn alerts_tab_shows_list_detail_and_expands() {
        let mut app = test_app(Tab::Alerts, false);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("ALERTS [1] · OFFICIAL"), "{t}");
        assert!(t.contains("ALERT DETAIL [ECCC]"), "{t}");
        assert!(t.contains("Snowfall with total amounts"), "{t}");
        assert!(t.contains("INSTRUCTIONS"), "{t}");
        // Medium narrow layout: accordion, Enter expands the selected alert.
        let mut app = test_app(Tab::Alerts, false);
        let t = joined(&render(&mut app, 70, 22));
        assert!(t.contains("ALERTS [1] · OFFICIAL"), "{t}");
        assert!(!t.contains("Snowfall with total amounts"), "collapsed by default:\n{t}");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let t = joined(&render(&mut app, 70, 22));
        assert!(t.contains("Snowfall with total amounts"), "expanded view:\n{t}");
        assert!(t.contains("INSTRUCTIONS"), "{t}");
    }

    #[test]
    fn briefing_tab_shows_sources_confidence_and_fields() {
        let mut app = test_app(Tab::Briefing, false);
        let t = joined(&render(&mut app, 140, 42));
        for needle in [
            "INTEL // BRIEFING [RULE ENGINE]",
            "NEXT 12 HOURS",
            "COMMUTE / TRAVEL",
            "CROSS-CHECK [XCHK HIGH 100/100]",
            "[AGREE] current temp",
            "CONFIDENCE HIGH",
            "SOURCES // CROSS-CHECK",
        ] {
            assert!(t.contains(needle), "missing {needle:?} in:\n{t}");
        }
        // Disagreement styling: flipping the official temperature lowers confidence.
        let weather = sample_weather();
        let mut official = weather.clone();
        official.current.temp_c += 8.0;
        let mut app = test_app(Tab::Briefing, false);
        let loc_key = app.active_location().key();
        let seq = app.seq;
        let chain = ChainResult {
            sources: vec![
                ForecastSource { source: SourceId::EcccCitypage.info(), data: official, stale: false },
                ForecastSource { source: SourceId::OpenMeteo.info(), data: weather, stale: false },
            ],
            errors: vec![],
        };
        app.apply_refreshed(loc_key, seq, Ok(chain), Ok((AlertsResult { alerts: vec![sample_alert()], note: None }, false)));
        app.set_tab(Tab::Briefing);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("[DISAGREE] current temp"), "{t}");
        assert!(t.contains("Source disagreement"), "{t}");
    }

    #[test]
    fn help_tab_documents_mouse_and_source_policy() {
        let mut app = test_app(Tab::Help, false);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("HELP // FIELD MANUAL"), "{t}");
        assert!(t.contains("MOUSE"), "{t}");
        assert!(t.contains("Right click: context menu"), "{t}");
        assert!(t.contains("SOURCE POLICY (official first)"), "{t}");
        assert!(t.contains("ECCC citypage"), "{t}");
        assert!(t.contains("AI CROSS-CHECK"), "{t}");
    }

    #[test]
    fn tiny_and_too_small_terminals_do_not_panic() {
        let mut app = test_app(Tab::Dashboard, false);
        let t = joined(&render(&mut app, 19, 7));
        assert!(t.contains("TERMINAL TOO SMALL"), "{t}");
        // Odd sizes around the layout thresholds.
        for (w, h) in [(20u16, 8u16), (33, 10), (79, 16), (99, 24), (111, 26), (112, 20), (160, 50)] {
            for tab in Tab::ALL {
                let mut app = test_app(tab, true);
                let lines = render(&mut app, w, h);
                assert_eq!(lines.len(), h as usize);
            }
        }
    }

    fn key(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    #[test]
    fn controls_strip_draws_every_picker_on_wide_terminal() {
        let mut app = test_app(Tab::Dashboard, false);
        let t = joined(&render(&mut app, 140, 42));
        for kind in DropdownKind::ALL {
            let r = app
                .hits
                .rect_of(&HitTarget::Dropdown(kind))
                .unwrap_or_else(|| panic!("missing control {kind:?}"));
            assert!(r.width > 4 && r.height == 1, "{kind:?}: {r:?}");
        }
        for needle in [
            "LOC WINNIPEG ▾",
            "UNITS AUTO ▾",
            "MAP FULL ▾",
            "LAYER COMPOSITE ▾",
            "RANGE 240KM ▾",
            "SPEED NORMAL ▾",
            "THEME AMBER ▾",
        ] {
            assert!(t.contains(needle), "missing {needle:?} in\n{t}");
        }
    }

    #[test]
    fn dropdown_keyboard_navigation_and_escape() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        key(&mut app, KeyCode::Char('u'));
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("SELECT // UNITS"), "{t}");
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Units);
        assert_eq!(app.dropdown.as_ref().unwrap().selected, 2);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Enter);
        assert!(app.dropdown.is_none());
        assert_eq!(app.config.units, UnitsSetting::Metric);
        assert!(app.status.contains("Units"), "{}", app.status);
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveConfig)));

        key(&mut app, KeyCode::Char('m'));
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Map);
        key(&mut app, KeyCode::Up);
        key(&mut app, KeyCode::Esc);
        assert!(app.dropdown.is_none());
        assert_eq!(app.config.map, MapSetting::Full);
        key(&mut app, KeyCode::Char('e'));
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Theme);
        key(&mut app, KeyCode::Char('e'));
        assert!(app.dropdown.is_none());
        key(&mut app, KeyCode::Char('f'));
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.config.anim_speed, AnimSpeed::Fast);
    }

    #[test]
    fn dropdowns_open_with_real_mouse_and_right_click() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Dropdown(DropdownKind::Map));
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Map);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("SELECT // MAP UNDERLAY"), "{t}");
        assert!(t.contains("COAST"), "{t}");
        let (x, y) = point_for(&app, &HitTarget::DropdownItem(DropdownKind::Map, 1));
        app.handle_mouse(mouse(MouseEventKind::Moved, x, y));
        assert_eq!(app.dropdown.as_ref().unwrap().selected, 1);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), x, y));
        assert!(app.dropdown.is_none());
        assert_eq!(app.config.map, MapSetting::Coast);
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveConfig)));
        let _ = render(&mut app, 140, 42);
        click(&mut app, &HitTarget::Dropdown(DropdownKind::Speed));
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Speed);
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 1, 1));
        assert!(app.dropdown.is_none());
        assert_eq!(app.config.anim_speed, AnimSpeed::Normal);
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::Dropdown(DropdownKind::Theme));
        assert!(app.menu.is_none());
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Theme);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("SELECT // THEME"), "{t}");
        click(&mut app, &HitTarget::Dropdown(DropdownKind::Theme));
        assert!(app.dropdown.is_none());
    }

    #[test]
    fn dropdown_applies_all_controls_and_saves() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = render(&mut app, 140, 42);
        app.apply_dropdown(DropdownKind::Theme, 1);
        assert_eq!(app.config.theme, ThemeSetting::Green);
        app.apply_dropdown(DropdownKind::Map, 2);
        assert_eq!(app.config.map, MapSetting::Borders);
        app.apply_dropdown(DropdownKind::Product, 2);
        assert_eq!(app.config.radar_product, RadarProduct::Snow);
        app.apply_dropdown(DropdownKind::Range, 0);
        assert_eq!(app.config.radar_zoom, 0);
        assert_eq!(app.radar.view.zoom, 0);
        app.apply_dropdown(DropdownKind::Speed, 2);
        assert_eq!(app.config.anim_speed, AnimSpeed::Fast);
        app.apply_dropdown(DropdownKind::Units, 1);
        assert_eq!(app.config.units, UnitsSetting::Imperial);
        let acts = app.take_actions();
        assert_eq!(acts.iter().filter(|a| matches!(a, Action::SaveConfig)).count(), 6);
        let radar_reqs = acts.iter().filter(|a| matches!(a, Action::Radar(_))).count();
        assert_eq!(radar_reqs, 2, "{acts:?}");
        let t = joined(&render(&mut app, 140, 42));
        for needle in ["THEME GREEN", "MAP BORDERS", "LAYER SNOW", "RANGE 960KM", "SPEED FAST"] {
            assert!(t.contains(needle), "missing {needle:?} in\n{t}");
        }
    }

    #[test]
    fn station_dropdown_switches_locations_adds_and_detects() {
        let mut app = test_app(Tab::Dashboard, false);
        app.config.locations.push(SavedLocation {
            name: "Toronto".into(),
            region: "Ontario".into(),
            country: "Canada".into(),
            country_code: "CA".into(),
            latitude: 43.65,
            longitude: -79.38,
            timezone: "America/Toronto".into(),
            home: false,
        });
        let _ = render(&mut app, 140, 42);
        key(&mut app, KeyCode::Char('s'));
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("SELECT // SAVED LOCATIONS"), "{t}");
        assert!(t.contains("★ Winnipeg"), "{t}");
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.loc_index, 1);
        assert_eq!(app.active_location().name, "Toronto");

        let _ = render(&mut app, 140, 42);
        app.open_dropdown(DropdownKind::Station);
        app.apply_dropdown(DropdownKind::Station, 2);
        assert_eq!(app.mode, InputMode::AddLocation);

        app.mode = InputMode::Normal;
        let _ = app.take_actions();
        app.open_dropdown(DropdownKind::Station);
        app.apply_dropdown(DropdownKind::Station, 3);
        assert!(app.dropdown.is_none());
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::DetectLocation)));
        assert!(app.status.contains("Detecting"), "{}", app.status);
    }

    #[test]
    fn applied_detection_sets_home_station_and_switches_to_it() {
        let mut app = test_app(Tab::Dashboard, false);
        app.config.locations.push(SavedLocation {
            name: "Toronto".into(),
            region: "Ontario".into(),
            country: "Canada".into(),
            country_code: "CA".into(),
            latitude: 43.65,
            longitude: -79.38,
            timezone: "America/Toronto".into(),
            home: false,
        });
        let _ = render(&mut app, 140, 42);
        let _ = app.take_actions();
        let det = crate::locate::Detection {
            location: SavedLocation {
                name: "Calgary".into(),
                region: "Alberta".into(),
                country: "Canada".into(),
                country_code: "CA".into(),
                latitude: 51.05,
                longitude: -114.07,
                timezone: "America/Edmonton".into(),
                home: false,
            },
            source: crate::locate::DetectSource::IpApi,
            note: "Detected Calgary, Alberta via ipapi.co (51.05, -114.07)".into(),
            failed: false,
        };
        app.apply_located(det);
        assert_eq!(app.loc_index, 0);
        assert_eq!(app.active_location().name, "Calgary");
        assert!(app.active_location().home);
        assert_eq!(app.config.locations.iter().filter(|l| l.home).count(), 1);
        assert!(app.config.locations.iter().any(|l| l.name == "Winnipeg" && !l.home));
        assert!(app.status.contains("ipapi.co"), "{}", app.status);
        let acts = app.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::SaveConfig)));
        assert!(acts.iter().any(|a| matches!(a, Action::FetchData)));
        assert!((app.radar.view.center_lat - 51.05).abs() < 0.01);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("LOC CALGARY"), "{t}");
    }

    #[test]
    fn animation_speed_controls_frame_step() {
        let mut app = test_app(Tab::Radar, true);
        let f = sample_frame();
        app.radar.frames = vec![f.clone(), f.clone(), f.clone()];
        app.radar.playing = true;
        app.radar.loading = false;
        app.config.anim_speed = AnimSpeed::Fast;
        app.radar.index = 0;
        app.on_tick(1_000_000);
        assert_eq!(app.radar.index, 1);
        app.config.anim_speed = AnimSpeed::Slow;
        app.radar.index = 0;
        app.on_tick(1_000_250);
        assert_eq!(app.radar.index, 0);
        app.on_tick(1_000_500);
        assert_eq!(app.radar.index, 0);
        app.on_tick(1_000_750);
        assert_eq!(app.radar.index, 0);
        app.on_tick(1_001_000);
        assert_eq!(app.radar.index, 1);
    }

    #[test]
    fn refresh_updates_changes_history_and_briefing_sections() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = app.take_actions();
        let loc_key = app.active_location().key();
        let seq = app.seq;
        let mut w2 = sample_weather();
        w2.current.temp_c += 3.0;
        w2.current.wind_kmh += 8.0;
        w2.current.time += chrono::Duration::hours(1);
        w2.fetched_at = w2.now_unix();
        let chain = ChainResult {
            sources: vec![
                ForecastSource { source: SourceId::EcccCitypage.info(), data: w2.clone(), stale: false },
                ForecastSource { source: SourceId::OpenMeteo.info(), data: w2, stale: false },
            ],
            errors: vec![],
        };
        app.apply_refreshed(loc_key.clone(), seq, Ok(chain), Ok((AlertsResult { alerts: vec![sample_alert()], note: None }, false)));
        assert!(app.previous_sample.is_some());
        assert_eq!(app.history.samples(&loc_key).len(), 2);
        let d = app.data.as_ref().unwrap();
        assert!(d.briefing.changes.contains("Since last refresh"), "{}", d.briefing.changes);
        assert!(d.briefing.changes.contains("temperature +3.0°C"), "{}", d.briefing.changes);
        assert!(d.briefing.changes.contains("wind +8 km/h"), "{}", d.briefing.changes);
        assert!(d.briefing.history.contains("History (2 samples over 1 h 00 min)"), "{}", d.briefing.history);
        assert!(d.briefing.history.contains("temperature rising"), "{}", d.briefing.history);
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveHistory)));
        app.set_tab(Tab::Briefing);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("WHAT CHANGED SINCE LAST REFRESH"), "{t}");
        assert!(t.contains("HISTORY TREND"), "{t}");
        // Alerts tab shows rank numbers and the plain-language meaning.
        app.set_tab(Tab::Alerts);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("#1 [SEVERE] Snowfall Warning"), "{t}");
        assert!(t.contains("WHAT IT MEANS FOR YOU"), "{t}");
        assert!(t.contains("slippery"), "{t}");
    }

    #[test]
    fn dashboard_shows_extra_conditions_and_offline_last_good() {
        let mut app = test_app(Tab::Dashboard, false);
        app.aqhi = Some(crate::api::aqhi::AqhiReading {
            value: 2.1,
            station: "Winnipeg".into(),
            observed: "2026-12-24T19:00:00Z".into(),
        });
        let t = joined(&render(&mut app, 140, 42));
        for needle in [
            "DEW ",
            "PRES ",
            "VIS ",
            "UV ",
            "AQHI 2.1 LOW",
            "SUN ↑",
            "DAY ",
            "MOON ",
            "UPD ",
            "REFRESH 10M ▾",
        ] {
            assert!(t.contains(needle), "missing {needle:?} in:\n{t}");
        }
        // Stale (cached) data: keep it on screen and show the last good time.
        let loc_key = app.active_location().key();
        let seq = app.seq;
        let mut w = sample_weather();
        w.fetched_at = w.now_unix() - 3600;
        let chain = ChainResult {
            sources: vec![
                ForecastSource { source: SourceId::EcccCitypage.info(), data: w.clone(), stale: true },
                ForecastSource { source: SourceId::OpenMeteo.info(), data: w, stale: true },
            ],
            errors: vec![],
        };
        app.apply_refreshed(loc_key.clone(), seq, Ok(chain), Ok((AlertsResult { alerts: vec![sample_alert()], note: None }, false)));
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("CACHED"), "{t}");
        assert!(t.contains("last good data"), "{t}");
        // A failed refresh keeps the good cached data on screen.
        app.apply_refreshed(loc_key, seq, Err("network down".into()), Err("offline".into()));
        assert!(app.data.is_some(), "cached data must survive a failed refresh");
        assert!(app.status.contains("refresh failed"), "{}", app.status);
    }

    #[test]
    fn outlook_tab_shows_wind_chart_weekly_totals_sun_moon_yesterday() {
        let mut app = test_app(Tab::Outlook, true);
        let t = joined(&render(&mut app, 140, 42));
        for needle in [
            "WIND // COMPASS",
            "NEXT 24H // TEMP + PRECIP CHANCE",
            "7-DAY // HI-LO RANGE + PRECIP",
            "PRECIP TOTALS",
            "SUN // MOON // AIR // UPDATE",
            "YESTERDAY COMPARISON",
            "NEXT 24H ",
            "NEXT 7 DAYS ",
            "SUNRISE ",
            "MOON ",
            "LAST GOOD ",
            "Yesterday:",
            "PAST 6H ",
        ] {
            assert!(t.contains(needle), "missing {needle:?} in:\n{t}");
        }
        // Narrow terminal: one scrollable outlook panel.
        let t = joined(&render(&mut app, 80, 24));
        assert!(t.contains("OUTLOOK // SCROLL"), "{t}");
        assert!(t.contains("WIND // COMPASS"), "{t}");
        // Right-click menu works on the outlook panels.
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::Panel(PanelKind::Outlook));
        let m = app.menu.as_ref().expect("outlook menu");
        assert!(m.items.iter().any(|i| i.label.contains("Export view")), "{:?}", m.items);
        app.menu = None;
    }

    #[test]
    fn sources_tab_shows_origins_and_field_differences() {
        let mut app = test_app(Tab::Sources, true);
        // Make the two sources disagree on temperature so the why-line shows.
        if let Some(d) = app.data.as_mut() {
            if let Some(src) = d.all_sources.get_mut(1) {
                src.data.current.temp_c += 6.0;
            }
            let now_ref = crate::crosscheck::reference_time(&d.all_sources);
            d.crosscheck = crate::crosscheck::build_crosscheck(&d.all_sources, None, now_ref);
        }
        let t = joined(&render(&mut app, 140, 42));
        for needle in [
            "STATIONS // SOURCES // CROSS-CHECK",
            "PRIMARY SOURCE // VALUE PROVENANCE",
            "origin: ",
            "model grid 49.88",
            "ALL SOURCES THAT ANSWERED",
            "FIELD-BY-FIELD CROSS-CHECK",
            "[DISAGREE] current temp",
            "why: ",
            "RADAR SOURCE",
            "CONFIDENCE",
        ] {
            assert!(t.contains(needle), "missing {needle:?} in:\n{t}");
        }
    }

    #[test]
    fn banner_hides_when_nothing_is_active_and_watch_rules_show() {
        let mut app = test_app(Tab::Dashboard, false);
        // Default watch rules already fire on the cold fixture, but the official
        // alert wins the banner while it is active.
        assert!(!app.triggers.is_empty(), "frost watch should fire on the fixture");
        if let Some(d) = app.data.as_mut() {
            d.alerts.clear();
        }
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("MY WATCH // FROST WATCH"), "{t}");
        // Disable all rules and clear alerts: no banner row at all.
        for r in &mut app.config.watch {
            r.enabled = false;
        }
        app.refresh_watch(false);
        let _ = app.take_actions();
        let t = joined(&render(&mut app, 140, 42));
        assert!(app.triggers.is_empty());
        assert!(app.hits.rect_of(&HitTarget::Panel(PanelKind::Banner)).is_none(), "banner must hide when nothing is active");
        assert!(!t.contains("NO ACTIVE ALERTS"), "{t}");
        assert!(!t.contains("MY WATCH //"), "{t}");
    }

    #[test]
    fn watch_overlay_edits_rules_with_keyboard_and_mouse() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = app.take_actions();
        key(&mut app, KeyCode::Char('w'));
        assert!(app.watch_open);
        let t = joined(&render(&mut app, 140, 42));
        for needle in ["MY WATCH // PERSONAL ALERTS", "FROST", "WIND", "RAIN/SNOW START", "TEMP DROP", "ACTIVE — "] {
            assert!(t.contains(needle), "missing {needle:?} in:\n{t}");
        }
        // Add a rule.
        let before = app.config.watch.len();
        key(&mut app, KeyCode::Char('a'));
        assert_eq!(app.config.watch.len(), before + 1);
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveConfig)));
        // Toggle the selected rule with Enter and adjust its threshold.
        let enabled = app.config.watch[app.watch_sel].enabled;
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.config.watch[app.watch_sel].enabled, !enabled);
        let th = app.config.watch[app.watch_sel].threshold;
        key(&mut app, KeyCode::Char('+'));
        assert_eq!(app.config.watch[app.watch_sel].threshold, th + app.config.watch[app.watch_sel].kind.step());
        // Mouse click on a row toggles it.
        let _ = render(&mut app, 140, 42);
        let row = app.hits.rect_of(&HitTarget::WatchRow(1)).expect("watch row").clone();
        let was = app.config.watch[1].enabled;
        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), row.x + 1, row.y));
        assert_eq!(app.config.watch[1].enabled, !was);
        assert!(app.watch_open, "clicking a row keeps the overlay open");
        // Remove the selected rule, then close with Esc.
        let n = app.config.watch.len();
        key(&mut app, KeyCode::Char('x'));
        assert_eq!(app.config.watch.len(), n - 1);
        key(&mut app, KeyCode::Esc);
        assert!(!app.watch_open);
    }

    #[test]
    fn export_menu_builds_text_and_html_and_copy() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = app.take_actions();
        if let Some(d) = app.data.as_mut() {
            if let Some(a) = d.alerts.first_mut() {
                a.event = "<Storm & Wind>".into();
            }
        }
        key(&mut app, KeyCode::Char('x'));
        assert!(app.menu.is_some());
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("EXPORT VIEW"), "{t}");
        assert!(t.contains("Save as text file"), "{t}");
        assert!(t.contains("Save as HTML file"), "{t}");
        assert!(t.contains("Copy view to clipboard"), "{t}");
        // Pick the text export (first entry), type a folder and confirm.
        key(&mut app, KeyCode::Enter);
        assert!(matches!(app.mode, InputMode::ExportFolder));
        app.export_dir_input = "/tmp/weather-tui-test-out".into();
        let prompt = joined(&render(&mut app, 140, 42));
        assert!(prompt.contains("EXPORT // TEXT FILE"), "{prompt}");
        key(&mut app, KeyCode::Enter);
        let acts = app.take_actions();
        let saved = acts
            .iter()
            .find_map(|a| match a {
                Action::SaveExport { path, content } => Some((path.clone(), content.clone())),
                _ => None,
            })
            .expect("save export action");
        assert_eq!(saved.0.parent().unwrap().to_str().unwrap(), "/tmp/weather-tui-test-out");
        assert!(saved.0.file_name().unwrap().to_str().unwrap().starts_with("weather-winnipeg-"));
        assert!(saved.0.extension().unwrap() == "txt");
        for needle in ["Weather TUI view", "CURRENT", "HOURLY FORECAST", "DAILY FORECAST", "BRIEFING", "ALERTS", "<Storm & Wind>"] {
            assert!(saved.1.contains(needle), "missing {needle:?} in export:\n{}", saved.1);
        }
        assert!(acts.iter().any(|a| matches!(a, Action::SaveConfig)));
        assert_eq!(app.config.export_dir, "/tmp/weather-tui-test-out");
        // HTML export escapes markup in alert text.
        let html = app.export_html();
        assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
        assert!(html.contains("&lt;Storm &amp; Wind&gt;"), "{html}");
        assert!(html.contains("Weather TUI — Winnipeg"), "{html}");
        // Copy entry in the export menu queues OSC 52 text.
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Down);
        key(&mut app, KeyCode::Enter);
        let acts = app.take_actions();
        assert!(acts.iter().any(|a| matches!(a, Action::CopyText(t) if t.contains("Weather TUI view"))), "{acts:?}");
        // Esc in the folder prompt cancels.
        key(&mut app, KeyCode::Char('x'));
        key(&mut app, KeyCode::Enter);
        key(&mut app, KeyCode::Esc);
        assert!(matches!(app.mode, InputMode::Normal));
    }

    #[test]
    fn interval_dropdown_and_last_location_persist() {
        let mut app = test_app(Tab::Dashboard, false);
        let _ = app.take_actions();
        key(&mut app, KeyCode::Char('i'));
        assert_eq!(app.dropdown.as_ref().unwrap().kind, DropdownKind::Interval);
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("SELECT // AUTO REFRESH"), "{t}");
        key(&mut app, KeyCode::End);
        key(&mut app, KeyCode::Enter);
        assert_eq!(app.config.refresh_secs, 3600);
        assert!(app.refresh_due_s > 0);
        assert!(app.take_actions().iter().any(|a| matches!(a, Action::SaveConfig)));
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("REFRESH 1H ▾"), "{t}");
        // Switching location remembers it, and a new app restores it.
        let mut second = app.active_location().clone();
        second.name = "Calgary".into();
        second.latitude = 51.05;
        second.longitude = -114.07;
        second.home = false;
        app.config.locations.push(second);
        app.set_location(1);
        assert_eq!(app.config.last_location, app.active_location().key());
        let _ = app.take_actions();
        let intel = std::sync::Arc::new(crate::ai::Intelligence::with_backend(None));
        let restored = App::new(std::path::PathBuf::from("test-config.toml"), app.config.clone(), intel);
        assert_eq!(restored.loc_index, 1);
        assert_eq!(restored.active_location().name, "Calgary");
    }

    #[test]
    fn radar_timeline_clicks_switch_frames_and_loop_pauses() {
        let mut app = test_app(Tab::Radar, true);
        let f = sample_frame();
        app.radar.frames = vec![f.clone(), f.clone(), f.clone()];
        app.radar.index = 2;
        app.radar.playing = true;
        app.radar.loading = false;
        let t = joined(&render(&mut app, 140, 42));
        assert!(t.contains("TIMELINE "), "{t}");
        assert!(t.contains("click tick"), "{t}");
        let before = app.radar.index;
        click(&mut app, &HitTarget::RadarFrame(0));
        assert_eq!(app.radar.index, 0);
        assert!(!app.radar.playing, "clicking the timeline pauses the loop");
        assert_ne!(before, app.radar.index);
        assert!(app.status.contains("Radar frame 1/3"), "{}", app.status);
        // Right-click on the timeline opens its menu.
        let _ = render(&mut app, 140, 42);
        right_click(&mut app, &HitTarget::Panel(PanelKind::RadarTimeline));
        let m = app.menu.as_ref().expect("timeline menu");
        assert!(m.items.iter().any(|i| i.label.contains("Play / pause")), "{:?}", m.items);
        app.menu = None;
    }

    #[test]
    fn aqhi_event_applies_only_to_the_active_location() {
        let mut app = test_app(Tab::Dashboard, false);
        let key = app.active_location().key();
        let reading = crate::api::aqhi::AqhiReading {
            value: 4.2,
            station: "Winnipeg".into(),
            observed: "2026-12-24T19:00:00Z".into(),
        };
        app.apply_aqhi("other-key".into(), Ok(Some(reading.clone())));
        assert!(app.aqhi.is_none());
        app.apply_aqhi(key.clone(), Ok(Some(reading)));
        assert_eq!(app.aqhi.as_ref().unwrap().value, 4.2);
        assert_eq!(app.aqhi_error, None);
        app.apply_aqhi(key, Err("offline".into()));
        assert!(app.aqhi.is_none());
        assert_eq!(app.aqhi_error.as_deref(), Some("offline"));
    }
}
