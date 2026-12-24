//! Rule-based intelligence: always available, no model needed.
//!
//! The rules read the same tool outputs (`get_forecast`, `compute_trends`,
//! `get_alerts`, `get_radar_summary`) that the model backend receives, then
//! turn them into plain-language results: a headline, a next-12-hours
//! summary, commute guidance, severe weather flags and a radar hint.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::ai::history::Sample;
use crate::ai::tools::{self, ToolContext};
use crate::api::alerts::alert_meaning;
use crate::crosscheck::CheckStatus;
use crate::radar::{level_label, nowcast_confidence};
use crate::units::compass_word;
use crate::wmo;

// Thresholds (metric). Tuned for a Canadian / northern-US climate.
pub const COLD_INFO_C: f64 = -20.0;
pub const COLD_WATCH_C: f64 = -28.0;
pub const COLD_WARNING_C: f64 = -40.0;
pub const HEAT_WATCH_C: f64 = 30.0;
pub const HEAT_WARNING_C: f64 = 38.0;
pub const GUST_INFO_KMH: f64 = 50.0;
pub const GUST_WATCH_KMH: f64 = 60.0;
pub const GUST_WARNING_KMH: f64 = 90.0;
pub const SNOW_WATCH_CM: f64 = 4.0;
pub const SNOW_WARNING_CM: f64 = 10.0;
pub const RAIN_HEAVY_HOUR_MM: f64 = 7.5;
pub const RAIN_WATCH_TOTAL_MM: f64 = 15.0;
pub const FOG_WATCH_M: f64 = 1000.0;
pub const UV_WATCH: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagLevel {
    Info,
    Watch,
    Warning,
}

impl FlagLevel {
    fn order(self) -> u8 {
        match self {
            FlagLevel::Warning => 3,
            FlagLevel::Watch => 2,
            FlagLevel::Info => 1,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            FlagLevel::Warning => "WARNING",
            FlagLevel::Watch => "WATCH",
            FlagLevel::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flag {
    pub level: FlagLevel,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BriefSource {
    Rules,
    Model(String),
}

impl BriefSource {
    pub fn label(&self) -> String {
        match self {
            BriefSource::Rules => "rule-based analysis".into(),
            BriefSource::Model(m) => format!("model: {m}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Briefing {
    pub source: BriefSource,
    pub headline: String,
    pub next12h: String,
    pub commute: String,
    /// What changed since the last refresh (rule-based fact).
    pub changes: String,
    /// Trend over the cached refresh history (rule-based fact).
    pub history: String,
    pub flags: Vec<Flag>,
    /// Radar hint. Filled after the model runs if the model leaves it empty.
    pub radar_hint: String,
    pub generated_at: i64,
    /// Extra status line, e.g. why the rule-based result is shown.
    pub note: Option<String>,
    /// Source cross-check lines: confidence, trust decision and per-field notes.
    pub crosscheck: Vec<String>,
}

impl Briefing {
    pub fn edited_by_model(&self) -> bool {
        matches!(self.source, BriefSource::Model(_))
    }
}

fn f(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(f64::NAN)
}

fn fin(v: f64) -> bool {
    v.is_finite()
}

fn clock(iso: &str) -> String {
    // "2026-12-24T14:00" -> "14:00"
    iso.get(11..16).unwrap_or(iso).to_string()
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("{n} {one}") } else { format!("{n} {many}") }
}

/// Plain-language headline for current conditions.
pub fn headline(ctx: &ToolContext) -> String {
    let cur = match tools::call(ctx, "get_current", &json!({})) {
        Ok(v) => v,
        Err(e) => return format!("Current conditions unavailable: {e}"),
    };
    let units = ctx.units;
    let mut s = format!(
        "Now {}, feels like {}. {}.",
        units.fmt_temp(f(&cur, "temp_c")),
        units.fmt_temp(f(&cur, "feels_c")),
        wmo::describe(cur["code"].as_i64().unwrap_or(-1))
    );
    let gust = cur.get("gust_kmh").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if gust >= GUST_INFO_KMH {
        s.push_str(&format!(
            " Wind {} with gusts to {}.",
            units.fmt_wind(f(&cur, "wind_kmh")),
            units.fmt_wind(gust)
        ));
    } else {
        s.push_str(&format!(" Wind {} {}.", cur["wind_dir"].as_str().unwrap_or(""), units.fmt_wind(f(&cur, "wind_kmh"))));
    }
    if let Some(a) = ctx.alerts.first() {
        s.push_str(&format!(" Active alert: {}.", a.event));
    }
    s
}

/// Next `hours` hours in plain words, built from `compute_trends` and `get_forecast`.
pub fn next_hours_text(ctx: &ToolContext, hours: usize) -> String {
    let trends = match tools::call(ctx, "compute_trends", &json!({"hours": hours})) {
        Ok(v) => v,
        Err(e) => return format!("Forecast unavailable: {e}"),
    };
    let forecast = match tools::call(ctx, "get_forecast", &json!({"hours": hours})) {
        Ok(v) => v,
        Err(e) => return format!("Forecast unavailable: {e}"),
    };
    let units = ctx.units;
    let slots = forecast["hours"].as_array().cloned().unwrap_or_default();
    if slots.is_empty() {
        return "No hourly forecast available.".into();
    }
    let mut parts: Vec<String> = Vec::new();

    // Temperature trend.
    let start = f(&trends, "temp_start_c");
    let end = f(&trends, "temp_end_c");
    let tmin = f(&trends, "temp_min_c");
    let tmax = f(&trends, "temp_max_c");
    let trend_word = trends["temp_trend"].as_str().unwrap_or("steady");
    let hr_word = plural(hours, "hour", "hours");
    let temp_s = match trend_word {
        "falling" => format!(
            "Temperatures fall from {} to {} over the next {hr_word} (low {}).",
            units.fmt_temp(start), units.fmt_temp(end), units.fmt_temp(tmin)
        ),
        "rising" => format!(
            "Temperatures rise from {} to {} over the next {hr_word} (high {}).",
            units.fmt_temp(start), units.fmt_temp(end), units.fmt_temp(tmax)
        ),
        _ => format!("Temperatures stay near {} over the next {hr_word}.", units.fmt_temp(start)),
    };
    parts.push(temp_s);

    // Feels-like extreme.
    let feels_min = f(&trends, "feels_min_c");
    let base = slots[0]["feels_c"].as_f64().unwrap_or(f64::NAN);
    if fin(feels_min) && fin(base) && (base - feels_min) >= 4.0 {
        parts.push(format!("Wind chill drops to {} at its lowest.", units.fmt_temp(feels_min)));
    }

    // Precipitation windows (contiguous wet hours).
    let mut windows: Vec<(usize, usize, Option<f64>, f64, f64, bool)> = Vec::new(); // (start, end, max_prob, rain, snow, freezing)
    let mut open: Option<(usize, usize, Option<f64>, f64, f64, bool)> = None;
    for (i, h) in slots.iter().enumerate() {
        let prob = h["precip_prob"].as_f64();
        let rain = h["rain_mm"].as_f64().unwrap_or(0.0);
        let snow = h["snow_cm"].as_f64().unwrap_or(0.0);
        let code = h["code"].as_i64().unwrap_or(-1);
        let wet = prob.unwrap_or(0.0) >= 40.0 || rain >= 0.1 || snow >= 0.1;
        if wet {
            open = match open {
                Some((s, _, mp, r, sn, fr)) => Some((
                    s,
                    i,
                    match (mp, prob) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, b) => b,
                    },
                    r + rain,
                    sn + snow,
                    fr || wmo::is_freezing(code),
                )),
                None => Some((i, i, prob, rain, snow, wmo::is_freezing(code))),
            };
        } else if let Some(w) = open.take() {
            windows.push(w);
        }
    }
    if let Some(w) = open.take() {
        windows.push(w);
    }
    // Also flag hours with only a moderate chance (30-39%) and no amounts.
    let chance_hours: Vec<usize> = slots
        .iter()
        .enumerate()
        .filter(|(_, h)| {
            let prob = h["precip_prob"].as_f64().unwrap_or(0.0);
            let rain = h["rain_mm"].as_f64().unwrap_or(0.0);
            let snow = h["snow_cm"].as_f64().unwrap_or(0.0);
            prob >= 25.0 && prob < 40.0 && rain < 0.1 && snow < 0.1
        })
        .map(|(i, _)| i)
        .collect();

    if windows.is_empty() {
        if chance_hours.is_empty() {
            parts.push("No precipitation expected.".into());
        } else {
            let h = &slots[chance_hours[0]];
            let kind = precip_word(trends["snow_total_cm"].as_f64().unwrap_or(0.0), trends["rain_total_mm"].as_f64().unwrap_or(0.0), h["code"].as_i64().unwrap_or(-1));
            parts.push(format!(
                "Small chance of {kind} around {} ({}%).",
                clock(h["time"].as_str().unwrap_or("")),
                h["precip_prob"].as_f64().unwrap_or(0.0).round()
            ));
        }
    } else {
        for (s, e, mp, rain, snow, freezing) in &windows {
            let start_t = clock(slots[*s]["time"].as_str().unwrap_or(""));
            let when = if s == e {
                format!("around {start_t}")
            } else {
                format!("{start_t}–{}", clock(&add_hour(slots[*e]["time"].as_str().unwrap_or(""))))
            };
            let mut text = String::new();
            if *freezing {
                text.push_str(&format!("Freezing precipitation possible {when}"));
            } else if *snow >= 0.1 {
                text.push_str(&format!("Snow likely {when}"));
            } else if *rain >= 0.1 {
                text.push_str(&format!("Rain likely {when}"));
            } else {
                let kind = precip_word(trends["snow_total_cm"].as_f64().unwrap_or(0.0), trends["rain_total_mm"].as_f64().unwrap_or(0.0), slots[*s]["code"].as_i64().unwrap_or(-1));
                text.push_str(&format!("{} possible {when}", capitalize(kind)));
            }
            if let Some(p) = mp {
                text.push_str(&format!(" (up to {}%)", p.round()));
            }
            if *snow >= 0.1 {
                text.push_str(&format!(", about {}", units.fmt_snow(*snow)));
            } else if *rain >= 0.1 {
                text.push_str(&format!(", about {}", units.fmt_precip(*rain)));
            }
            text.push('.');
            parts.push(text);
        }
    }

    // Wind.
    let max_wind = f(&trends, "max_wind_kmh");
    let max_gust = f(&trends, "max_gust_kmh");
    let dir = trends["wind_dir_at_max"].as_str().unwrap_or("");
    if max_gust >= GUST_INFO_KMH {
        parts.push(format!(
            "Wind {} up to {}, gusts to {}.",
            dir,
            units.fmt_wind(max_wind),
            units.fmt_wind(max_gust)
        ));
    } else if max_wind >= 15.0 {
        parts.push(format!("Wind {} up to {}.", dir, units.fmt_wind(max_wind)));
    }

    // Fog / visibility.
    if let Some(vis_km) = trends["min_visibility_km"].as_f64() {
        if fin(vis_km) && vis_km * 1000.0 < FOG_WATCH_M {
            parts.push(format!("Visibility drops to {}.", units.fmt_visibility(vis_km * 1000.0)));
        }
    }
    // Thunder.
    if let Some(th) = trends["thunder_hours"].as_array() {
        if let Some(first) = th.first().and_then(|v| v.as_str()) {
            parts.push(format!("Thunderstorms possible around {}.", clock(first)));
        }
    }
    // UV (daytime, warm season).
    let uv = f(&trends, "max_uv");
    if fin(uv) && uv >= 3.0 {
        parts.push(format!("UV index up to {}.", uv.round()));
    }
    parts.join(" ")
}

fn add_hour(iso: &str) -> String {
    // Add one hour to "YYYY-MM-DDTHH:MM" for an inclusive end time.
    chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M")
        .map(|t| (t + chrono::Duration::hours(1)).format("%Y-%m-%dT%H:%M").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn precip_word(snow_cm: f64, rain_mm: f64, code: i64) -> &'static str {
    if wmo::is_freezing(code) {
        "freezing rain"
    } else if snow_cm >= 0.1 && snow_cm >= rain_mm * 0.3 {
        "snow"
    } else if wmo::precip_kind(code) == wmo::PrecipKind::Snow {
        "snow"
    } else {
        "rain"
    }
}

/// The next commute window relative to the current local hour.
/// Returns (label, start hour, end hour), end exclusive, on a 24h clock.
pub fn commute_window(now_hour: u32) -> (&'static str, u32, u32) {
    if now_hour < 10 {
        ("Morning commute", 7, 9)
    } else if now_hour < 15 {
        ("Evening commute", 16, 18)
    } else if now_hour < 19 {
        ("Evening commute, now", now_hour, now_hour + 1)
    } else {
        ("Travel window", now_hour, now_hour + 2)
    }
}

/// Commute / travel guidance for the next relevant window.
pub fn commute_text(ctx: &ToolContext) -> String {
    let forecast = match tools::call(ctx, "get_forecast", &json!({"hours": 24})) {
        Ok(v) => v,
        Err(e) => return format!("Forecast unavailable: {e}"),
    };
    let units = ctx.units;
    let now_local = ctx.weather.current.time;
    let now_hour = now_local.format("%H").to_string().parse::<u32>().unwrap_or(12);
    let today = now_local.date();
    let (label, mut start, end) = commute_window(now_hour);
    if start < now_hour {
        start = now_hour;
    }

    // Gather hours that fall inside the window today (or tomorrow if the window wrapped past midnight).
    let mut window: Vec<&Value> = Vec::new();
    for h in forecast["hours"].as_array().into_iter().flatten() {
        let Some(t) = h["time"].as_str() else { continue };
        let Ok(dt) = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M") else { continue };
        let hr = dt.format("%H").to_string().parse::<u32>().unwrap_or(0);
        let day_off = (dt.date() - today).num_days();
        let in_window = if end <= 24 {
            day_off == 0 && hr >= start && hr < end
        } else {
            (day_off == 0 && hr >= start) || (day_off == 1 && hr < end - 24)
        };
        if in_window {
            window.push(h);
        }
    }
    if window.is_empty() {
        // Window is beyond the forecast horizon: fall back to the next 3 hours.
        window = forecast["hours"].as_array().map(|a| a.iter().take(3).collect()).unwrap_or_default();
    }
    if window.is_empty() {
        return format!("{label}: no hourly data.");
    }

    let max_prob = window.iter().filter_map(|h| h["precip_prob"].as_f64()).fold(0.0f64, f64::max);
    let rain: f64 = window.iter().map(|h| h["rain_mm"].as_f64().unwrap_or(0.0)).sum();
    let snow: f64 = window.iter().map(|h| h["snow_cm"].as_f64().unwrap_or(0.0)).sum();
    let freezing = window.iter().any(|h| wmo::is_freezing(h["code"].as_i64().unwrap_or(-1)));
    let thunder = window.iter().any(|h| wmo::is_thunder(h["code"].as_i64().unwrap_or(-1)));
    let max_gust = window.iter().filter_map(|h| h["gust_kmh"].as_f64()).fold(0.0f64, f64::max);
    let min_feels = window.iter().map(|h| h["feels_c"].as_f64().unwrap_or(f64::NAN)).fold(f64::INFINITY, f64::min);
    let min_vis = window.iter().filter_map(|h| h["visibility_km"].as_f64()).fold(f64::INFINITY, f64::min);
    let code = window[0]["code"].as_i64().unwrap_or(-1);

    let mut issues: Vec<String> = Vec::new();
    if freezing {
        issues.push("freezing precipitation — icy roads and walkways likely, delay if you can".into());
    } else if snow >= 0.5 {
        issues.push(format!(
            "snow ({}, up to {}%) — allow extra time and expect slippery roads",
            units.fmt_snow(snow),
            max_prob.round()
        ));
    } else if rain >= 0.5 {
        issues.push(format!(
            "rain ({}, up to {}%) — wet roads, allow a little extra time",
            units.fmt_precip(rain),
            max_prob.round()
        ));
    } else if max_prob >= 40.0 {
        let kind = precip_word(snow, rain, code);
        issues.push(format!("{} possible ({}%) — keep an eye on the sky", kind, max_prob.round()));
    }
    if thunder {
        issues.push("thunderstorms possible — be ready to wait it out".into());
    }
    if min_vis * 1000.0 < FOG_WATCH_M {
        issues.push(format!("low visibility ({}) — slow down and use headlights", units.fmt_visibility(min_vis * 1000.0)));
    }
    if max_gust >= GUST_WATCH_KMH {
        issues.push(format!("gusts to {} — crosswinds on open roads", units.fmt_wind(max_gust)));
    }
    let comfort = if !fin(min_feels) {
        String::new()
    } else if min_feels <= COLD_WARNING_C {
        format!("Feels like {} — cover all exposed skin, frostbite is fast.", units.fmt_temp(min_feels))
    } else if min_feels <= COLD_WATCH_C {
        format!("Feels like {} — cover exposed skin; frostbite is possible in 10–30 minutes.", units.fmt_temp(min_feels))
    } else if min_feels <= COLD_INFO_C {
        format!("Feels like {} — dress in warm layers.", units.fmt_temp(min_feels))
    } else if min_feels >= HEAT_WATCH_C {
        format!("Feels like {} — take water and shade breaks.", units.fmt_temp(min_feels))
    } else {
        String::new()
    };

    let head = match (start, end) {
        (7, 9) => format!("{label} (07:00–09:00)"),
        (16, 18) => format!("{label} (16:00–18:00)"),
        _ => format!("{label} ({:02}:00–{})", start, if end <= 24 { format!("{end:02}:00") } else { format!("{:02}:00 tomorrow", end - 24) }),
    };
    let body = if issues.is_empty() {
        "no weather problems expected on the road.".to_string()
    } else {
        format!("{}.", issues.join("; "))
    };
    if comfort.is_empty() {
        format!("{head}: {body}")
    } else {
        format!("{head}: {body} {comfort}")
    }
}

/// Severe / notable weather flags from the next 24 hours, daily forecast and alerts.
pub fn flags(ctx: &ToolContext) -> Vec<Flag> {
    let mut out: Vec<Flag> = Vec::new();
    let units = ctx.units;

    // Official alerts.
    for a in ctx.alerts {
        let level = match a.rank() {
            5 | 4 => FlagLevel::Warning,
            3 => FlagLevel::Watch,
            _ => FlagLevel::Info,
        };
        let meaning = alert_meaning(a, units);
        let detail = if a.areas.is_empty() {
            format!("{} What it means: {}", a.headline, meaning)
        } else {
            format!("{} — {} What it means: {}", a.headline, a.areas, meaning)
        };
        out.push(Flag { level, title: format!("{} alert ({})", a.event, a.source), detail });
    }

    // Cross-check verdict: a disagreement is informational, not a hazard.
    if let Some(cc) = ctx.crosscheck {
        if cc.disagree > 0 {
            out.push(Flag {
                level: FlagLevel::Info,
                title: format!("Source disagreement ({} field{})", cc.disagree, if cc.disagree == 1 { "" } else { "s" }),
                detail: format!("{} Confidence {}. {}", cc.summary, cc.confidence.label(), cc.reason),
            });
        } else if cc.single_source && !cc.preferred_is_official() {
            out.push(Flag {
                level: FlagLevel::Info,
                title: "Unverified source".into(),
                detail: cc.summary.clone(),
            });
        }
    }

    // Next 12 hours for short-term hazards.
    let t12 = tools::call(ctx, "compute_trends", &json!({"hours": 12})).unwrap_or(Value::Null);
    // Next 24 hours for longer hazards like snow totals.
    let t24 = tools::call(ctx, "compute_trends", &json!({"hours": 24})).unwrap_or(Value::Null);
    let fc = tools::call(ctx, "get_forecast", &json!({"hours": 24, "days": 7})).unwrap_or(Value::Null);

    let feels_min = f(&t12, "feels_min_c");
    if fin(feels_min) && feels_min <= COLD_WARNING_C {
        out.push(Flag {
            level: FlagLevel::Warning,
            title: "Extreme cold".into(),
            detail: format!("Feels like {} at the coldest. Frostbite on exposed skin in 5–10 minutes.", units.fmt_temp(feels_min)),
        });
    } else if fin(feels_min) && feels_min <= COLD_WATCH_C {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Severe wind chill".into(),
            detail: format!("Feels like {} at the coldest. Frostbite possible on exposed skin in 10–30 minutes.", units.fmt_temp(feels_min)),
        });
    } else if fin(feels_min) && feels_min <= COLD_INFO_C {
        out.push(Flag {
            level: FlagLevel::Info,
            title: "Cold with wind chill".into(),
            detail: format!("Feels like {} at the coldest. Dress in layers and cover hands and face.", units.fmt_temp(feels_min)),
        });
    }

    let feels_max = f(&t12, "feels_max_c");
    if fin(feels_max) && feels_max >= HEAT_WARNING_C {
        out.push(Flag {
            level: FlagLevel::Warning,
            title: "Dangerous heat".into(),
            detail: format!("Feels like up to {}. Avoid hard work outdoors, drink water often.", units.fmt_temp(feels_max)),
        });
    } else if fin(feels_max) && feels_max >= HEAT_WATCH_C {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Hot and humid".into(),
            detail: format!("Feels like up to {}. Take breaks in the shade and drink water.", units.fmt_temp(feels_max)),
        });
    }

    let gust = f(&t12, "max_gust_kmh");
    if fin(gust) && gust >= GUST_WARNING_KMH {
        out.push(Flag {
            level: FlagLevel::Warning,
            title: "Damaging wind gusts".into(),
            detail: format!("Gusts up to {} in the next 12 hours. Secure loose objects outdoors.", units.fmt_wind(gust)),
        });
    } else if fin(gust) && gust >= GUST_WATCH_KMH {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Strong wind gusts".into(),
            detail: format!("Gusts up to {} in the next 12 hours. Watch for blowing snow and crosswinds.", units.fmt_wind(gust)),
        });
    } else if fin(gust) && gust >= GUST_INFO_KMH {
        out.push(Flag {
            level: FlagLevel::Info,
            title: "Windy".into(),
            detail: format!("Gusts up to {} in the next 12 hours.", units.fmt_wind(gust)),
        });
    }

    let snow12 = f(&t12, "snow_total_cm");
    let snow24 = f(&t24, "snow_total_cm");
    if fin(snow12) && snow12 >= SNOW_WARNING_CM {
        out.push(Flag {
            level: FlagLevel::Warning,
            title: "Heavy snow".into(),
            detail: format!("About {} of snow in the next 12 hours. Travel may be difficult.", units.fmt_snow(snow12)),
        });
    } else if fin(snow12) && snow12 >= SNOW_WATCH_CM {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Snow".into(),
            detail: format!("About {} of snow in the next 12 hours. Roads may be slippery.", units.fmt_snow(snow12)),
        });
    } else if fin(snow24) && snow24 >= SNOW_WARNING_CM && !(fin(snow12) && snow12 >= SNOW_WARNING_CM) {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Snow in the next day".into(),
            detail: format!("About {} of snow in the next 24 hours.", units.fmt_snow(snow24)),
        });
    }
    if fin(snow12) && snow12 >= 2.0 && fin(gust) && gust >= GUST_WATCH_KMH {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Blowing snow".into(),
            detail: format!("{} of snow with gusts to {} can cut visibility on open roads.", units.fmt_snow(snow12), units.fmt_wind(gust)),
        });
    }

    if let Some(freezing) = t12["freezing_hours"].as_array() {
        if let Some(first) = freezing.first().and_then(|v| v.as_str()) {
            out.push(Flag {
                level: FlagLevel::Warning,
                title: "Freezing rain".into(),
                detail: format!("Freezing precipitation possible around {}. Icy roads and walkways.", clock(first)),
            });
        }
    }
    if let Some(th) = t12["thunder_hours"].as_array() {
        if let Some(first) = th.first().and_then(|v| v.as_str()) {
            out.push(Flag {
                level: FlagLevel::Watch,
                title: "Thunderstorms".into(),
                detail: format!("Thunderstorms possible around {} in the next 12 hours.", clock(first)),
            });
        }
    }

    let max_rain_hour = f(&t12, "max_rain_hour_mm");
    let rain12 = f(&t12, "rain_total_mm");
    if fin(max_rain_hour) && max_rain_hour >= RAIN_HEAVY_HOUR_MM {
        out.push(Flag {
            level: FlagLevel::Warning,
            title: "Heavy rain".into(),
            detail: format!("Up to {} of rain in one hour. Local flooding in low spots is possible.", units.fmt_precip(max_rain_hour)),
        });
    } else if fin(rain12) && rain12 >= RAIN_WATCH_TOTAL_MM {
        out.push(Flag {
            level: FlagLevel::Watch,
            title: "Rainfall".into(),
            detail: format!("About {} of rain in the next 12 hours.", units.fmt_precip(rain12)),
        });
    }

    if let Some(vis_km) = t12["min_visibility_km"].as_f64() {
        if fin(vis_km) && vis_km * 1000.0 < FOG_WATCH_M {
            out.push(Flag {
                level: FlagLevel::Watch,
                title: "Fog".into(),
                detail: format!("Visibility down to {}. Slow down when driving.", units.fmt_visibility(vis_km * 1000.0)),
            });
        }
    }

    if let Some(days) = fc["days"].as_array() {
        for d in days.iter().take(2) {
            let uv = d["uv_max"].as_f64().unwrap_or(0.0);
            if uv >= UV_WATCH {
                out.push(Flag {
                    level: FlagLevel::Watch,
                    title: "Very high UV".into(),
                    detail: format!("UV index up to {} on {}. Use sunscreen and shade around midday.", uv.round(), d["date"].as_str().unwrap_or("")),
                });
                break;
            }
        }
    }

    out.sort_by(|a, b| b.level.order().cmp(&a.level.order()));
    // Drop exact duplicates (for example, if an alert covers the same hazard as a rule).
    out.dedup_by(|a, b| a.title == b.title && a.detail == b.detail);
    out
}

/// Radar motion / nowcast hint from `get_radar_summary`.
pub fn radar_hint(ctx: &ToolContext) -> String {
    let r = match tools::call(ctx, "get_radar_summary", &json!({})) {
        Ok(v) => v,
        Err(_) => return "Radar is not loaded yet.".into(),
    };
    if r["available"] != Value::Bool(true) {
        return "Radar is not loaded yet.".into();
    }
    let units = ctx.units;
    let place = &ctx.location.name;
    let span = r["view_span_km"].as_f64().unwrap_or(240.0);
    let motion = match (r["motion_dir_deg"].as_f64(), r["motion_speed_kmh"].as_f64()) {
        (Some(dir), Some(speed)) if speed >= 5.0 => Some((dir, speed)),
        _ => None,
    };
    let motion_phrase = |dir: f64, speed: f64| -> String {
        format!(
            "moving {} at {}",
            compass_word(dir).to_string(),
            units.fmt_wind(speed)
        )
    };
    let eta_phrase = |eta: f64| -> String {
        let m = eta.round() as i64;
        if m <= 0 {
            "now".to_string()
        } else if m < 60 {
            format!("in about {m} min")
        } else {
            format!("in about {} h {} min", m / 60, m % 60)
        }
    };
    let track = r["track"].as_str().unwrap_or("none");
    let at_level = r["at_location_level"].as_u64().unwrap_or(0) as u8;
    let max_level = r["max_level"].as_u64().unwrap_or(0) as u8;
    let nearest_km = r["nearest_precip_km"].as_f64();
    let nearest_dist = nearest_km.map(|km| units.fmt_distance(km));

    let mut s = match track {
        "at_location" => {
            format!("Precipitation over {place} now ({})", level_label(at_level))
        }
        "likely" | "likely_to_arrive" | "possible" => {
            let dist = r["distance_to_location_km"].as_f64().unwrap_or(0.0);
            let eta = r["eta_minutes"].as_f64().unwrap_or(0.0);
            let d = units.fmt_distance(dist);
            let core = if dist < 3.0 {
                format!("Precipitation is almost on top of {place}")
            } else {
                format!("An area of precipitation is {d} from {place}")
            };
            let verb = if track == "likely" || track == "likely_to_arrive" { "and is likely to arrive" } else { "and may arrive" };
            match motion {
                Some((dir, speed)) => format!("{core}, {}, {verb} {} ({}).", motion_phrase(dir, speed), eta_phrase(eta), level_label(max_level)),
                None => format!("{core} {verb} {}.", eta_phrase(eta)),
            }
        }
        "unlikely" => {
            let base = match (nearest_dist.clone(), nearest_km) {
                (Some(d), Some(km)) => format!(
                    "Precipitation is {} {} ({})",
                    if km < 3.0 { "nearby".to_string() } else { format!("{d} {}", compass_word(r["nearest_precip_dir"].as_f64().unwrap_or(0.0))) },
                    "of {place}",
                    level_label(max_level)
                ),
                _ => format!("Precipitation is on the radar near {place}"),
            };
            match motion {
                Some((dir, speed)) => format!("{base}, {}, and does not look like it will reach {place} soon.", motion_phrase(dir, speed)),
                None => format!("{base}, and it looks stationary."),
            }
        }
        _ => format!("No precipitation on radar within {} of {place}.", units.fmt_distance(span)),
    };
    if track == "at_location" {
        match motion {
            Some((dir, speed)) => s.push_str(&format!(", {}.", motion_phrase(dir, speed))),
            None => s.push_str(" and it looks nearly stationary."),
        }
        s.push_str(" Check the loop for the trend.");
    }
    if let Some(an) = ctx.radar {
        let nc = nowcast_confidence(an);
        s.push_str(&format!(
            " Nowcast confidence {} ({}/100): {}.",
            nc.label,
            nc.score,
            nc.reasons.join("; ")
        ));
    }
    s
}

/// Signed temperature delta in the user's units, e.g. "+2.0°C".
fn fmt_temp_delta(ctx: &ToolContext, delta_c: f64) -> String {
    let v = if ctx.units.temp_unit() == "°F" { delta_c * 9.0 / 5.0 } else { delta_c };
    format!("{:+.1}{}", v, ctx.units.temp_unit())
}

fn fmt_wind_delta(ctx: &ToolContext, delta_kmh: f64) -> String {
    format!("{:+.0} {}", ctx.units.wind_value(delta_kmh), ctx.units.wind_unit())
}

fn fmt_pressure_delta(ctx: &ToolContext, delta_hpa: f64) -> String {
    if ctx.units.temp_unit() == "°F" {
        format!("{:+.2} inHg", delta_hpa * 0.029_53)
    } else {
        format!("{:+.1} hPa", delta_hpa)
    }
}

/// "What changed since last refresh": compares current conditions with the
/// previous snapshot for this location (in-session or loaded from history).
pub fn changes_text(ctx: &ToolContext) -> String {
    let name = &ctx.location.name;
    let Some(prev) = ctx.previous else {
        return format!("First refresh for {name}: no earlier snapshot to compare yet.");
    };
    let cur = Sample::from_weather(ctx.weather, ctx.now_unix);
    let units = ctx.units;
    let mut parts: Vec<String> = Vec::new();
    let d_temp = cur.temp_c - prev.temp_c;
    if d_temp.abs() >= 0.5 {
        parts.push(format!(
            "temperature {} ({} → {})",
            fmt_temp_delta(ctx, d_temp),
            units.fmt_temp(prev.temp_c),
            units.fmt_temp(cur.temp_c)
        ));
    }
    let d_feels = cur.feels_c - prev.feels_c;
    if d_feels.abs() >= 1.0 {
        parts.push(format!(
            "feels like {} (now {})",
            fmt_temp_delta(ctx, d_feels),
            units.fmt_temp(cur.feels_c)
        ));
    }
    let d_wind = cur.wind_kmh - prev.wind_kmh;
    if d_wind.abs() >= 3.0 {
        parts.push(format!(
            "wind {} (now {})",
            fmt_wind_delta(ctx, d_wind),
            units.fmt_wind(cur.wind_kmh)
        ));
    }
    let d_press = cur.pressure_hpa - prev.pressure_hpa;
    if d_press.abs() >= 0.8 {
        parts.push(format!("pressure {}", fmt_pressure_delta(ctx, d_press)));
    }
    let d_precip = cur.precip_mm - prev.precip_mm;
    if d_precip.abs() >= 0.2 {
        parts.push(format!(
            "precipitation {}{}",
            if d_precip >= 0.0 { "+" } else { "-" },
            units.fmt_precip(d_precip.abs())
        ));
    }
    if cur.code != prev.code {
        parts.push(format!(
            "conditions {} → {}",
            wmo::describe(prev.code),
            wmo::describe(cur.code)
        ));
    }
    let age = ctx.now_unix - prev.at_unix;
    let when = if age > 0 {
        format!(" ({} ago)", crate::crosscheck::age_text(age))
    } else {
        String::new()
    };
    if parts.is_empty() {
        format!("No significant change since last refresh{when}.")
    } else {
        format!("Since last refresh{when}: {}.", parts.join("; "))
    }
}

/// Trend over the cached refresh history for this location, when available.
pub fn history_text(ctx: &ToolContext) -> String {
    let key = ctx.location.key();
    let Some(h) = ctx.history else {
        return format!("History: no saved samples for {} yet.", ctx.location.name);
    };
    let saved = h.samples(&key).len();
    let Some(t) = h.trend(&key) else {
        return format!(
            "History: {saved} sample(s) saved for {}; trends appear after at least two refreshes.",
            ctx.location.name
        );
    };
    let units = ctx.units;
    let span = crate::crosscheck::age_text(t.span_min * 60);
    let mut parts = vec![format!(
        "temperature {} from {} to {} (low {}, high {})",
        t.temp_trend,
        units.fmt_temp(t.temp_start_c),
        units.fmt_temp(t.temp_latest_c),
        units.fmt_temp(t.temp_min_c),
        units.fmt_temp(t.temp_max_c)
    )];
    if t.pressure_change_hpa.abs() >= 0.8 {
        parts.push(format!(
            "pressure {} ({})",
            t.pressure_trend,
            fmt_pressure_delta(ctx, t.pressure_change_hpa)
        ));
    }
    if t.wind_change_kmh.abs() >= 3.0 {
        parts.push(format!(
            "wind {} (now {})",
            fmt_wind_delta(ctx, t.wind_change_kmh),
            units.fmt_wind(t.wind_latest_kmh)
        ));
    }
    if t.precip_total_mm >= 0.2 {
        parts.push(format!("precipitation {}", units.fmt_precip(t.precip_total_mm)));
    }
    format!("History ({} samples over {}): {}.", t.samples, span, parts.join("; "))
}

/// Lines describing the source cross-check for the briefing panel and the model digest.
pub fn crosscheck_lines(ctx: &ToolContext) -> Vec<String> {
    let Some(cc) = ctx.crosscheck else { return Vec::new() };
    let mut out = Vec::new();
    let pref = match cc.preferred {
        Some(p) => format!("{} ({})", p.tag(), p.tier.label().to_lowercase()),
        None => "none".into(),
    };
    out.push(format!(
        "CONFIDENCE {} {}/100 · preferred {} · {} agree, {} disagree, {} n/a",
        cc.confidence.label(),
        cc.score,
        pref,
        cc.agree,
        cc.disagree,
        cc.missing
    ));
    if !cc.reasons.is_empty() {
        out.push(format!("REASONS: {}", cc.reasons.join("; ")));
    }
    out.push(format!("VERDICT: {} {}", cc.summary, cc.reason));
    for f in &cc.fields {
        if f.status == CheckStatus::Disagree {
            out.push(format!(
                "[{}] {}: {} — why: {}",
                f.status.tag(),
                f.field,
                f.note,
                crate::crosscheck::explain_field(f)
            ));
        } else {
            out.push(format!("[{}] {}: {}", f.status.tag(), f.field, f.note));
        }
    }
    out
}

/// Build the full rule-based briefing.
pub fn build_rules_briefing(ctx: &ToolContext) -> Briefing {
    let mut flags = flags(ctx);
    flags.truncate(6);
    let mut hint = radar_hint(ctx);
    if let Some(cc) = ctx.crosscheck {
        if cc.fields.iter().any(|f| f.field == "radar coverage" && f.status == CheckStatus::Disagree) {
            hint.push_str(&format!(" Radar coverage cross-check disagrees ({} confidence).", cc.confidence.label()));
        }
    }
    Briefing {
        source: BriefSource::Rules,
        headline: headline(ctx),
        next12h: next_hours_text(ctx, 12),
        commute: commute_text(ctx),
        changes: changes_text(ctx),
        history: history_text(ctx),
        flags,
        radar_hint: hint,
        generated_at: ctx.now_unix,
        note: None,
        crosscheck: crosscheck_lines(ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::alerts::Alert;
    use crate::api::open_meteo::{parse_forecast, RawForecast, WeatherData};
    use crate::config::{SavedLocation, UnitsSetting};
    use crate::radar::{RadarView, Track};
    use crate::units::Units;

    fn weather() -> WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 100).unwrap()
    }

    fn ctx<'a>(loc: &'a SavedLocation, w: &'a WeatherData, alerts: &'a [Alert], radar: Option<&'a crate::radar::RadarAnalysis>) -> ToolContext<'a> {
        ToolContext { location: loc, units: Units::for_location(UnitsSetting::Auto, loc), weather: w, alerts, alerts_note: None, radar, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None }
    }

    #[test]
    fn briefing_has_all_sections() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let b = build_rules_briefing(&c);
        assert!(b.headline.contains("-12°C"), "{}", b.headline);
        assert!(b.headline.contains("feels like -19°C"), "{}", b.headline);
        assert!(b.next12h.contains("Temperatures"), "{}", b.next12h);
        assert!(b.commute.contains("commute") || b.commute.contains("Travel"), "{}", b.commute);
        assert_eq!(b.radar_hint, "Radar is not loaded yet.");
        assert_eq!(b.source, BriefSource::Rules);
        assert!(b.next12h.len() < 900);
        assert!(b.crosscheck.is_empty()); // no cross-check context -> no lines
    }

    #[test]
    fn briefing_renders_crosscheck_and_flags_disagreement() {
        use crate::crosscheck::{compare_forecasts, Confidence};
        use crate::sources::{ForecastSource, SourceId};
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let mut official = w.clone();
        official.current.temp_c += 5.0; // 5 C warmer than third party -> disagree
        let cc = compare_forecasts(
            &ForecastSource { source: SourceId::EcccCitypage.info(), data: official, stale: false },
            &ForecastSource { source: SourceId::OpenMeteo.info(), data: w.clone(), stale: false },
            None,
            0,
        );
        let c = ToolContext { crosscheck: Some(&cc), ..ctx(&loc, &w, &[], None) };
        let b = build_rules_briefing(&c);
        assert_eq!(b.crosscheck.len(), 3 + cc.fields.len());
        assert!(b.crosscheck[1].starts_with("REASONS:") && b.crosscheck[1].contains("beyond threshold"), "{:?}", b.crosscheck);
        assert!(b.crosscheck[0].contains("CONFIDENCE"), "{:?}", b.crosscheck);
        assert!(b.crosscheck[0].contains("ECCC·OFF"), "{:?}", b.crosscheck);
        assert!(b.crosscheck.iter().any(|l| l.starts_with("[DISAGREE] current temp")), "{:?}", b.crosscheck);
        assert!(b.flags.iter().any(|f| f.title.starts_with("Source disagreement")));
        assert!(!b.flags.iter().any(|f| f.title == "Unverified source"));
        // Agreeing sources produce no disagreement flag.
        let cc_ok = compare_forecasts(
            &ForecastSource { source: SourceId::EcccCitypage.info(), data: w.clone(), stale: false },
            &ForecastSource { source: SourceId::OpenMeteo.info(), data: w.clone(), stale: false },
            None,
            0,
        );
        let c_ok = ToolContext { crosscheck: Some(&cc_ok), ..ctx(&loc, &w, &[], None) };
        let b_ok = build_rules_briefing(&c_ok);
        assert_eq!(cc_ok.confidence, Confidence::High);
        assert!(b_ok.crosscheck[0].contains("HIGH 100/100"), "{:?}", b_ok.crosscheck);
        assert!(!b_ok.flags.iter().any(|f| f.title.starts_with("Source disagreement")));
    }

    #[test]
    fn flags_cold_wind_and_snow_thresholds() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let fl = flags(&c);
        // The fixture has gusts near 57 km/h and feels-like near -19: expect a wind info flag at least.
        assert!(!fl.is_empty());
        assert!(fl.iter().any(|f| f.title.contains("Wind") || f.title.contains("wind")), "{fl:?}");
        // Sorted by severity.
        for pair in fl.windows(2) {
            assert!(pair[0].level.order() >= pair[1].level.order());
        }
    }

    #[test]
    fn alert_becomes_flag_with_level() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let alerts = vec![Alert {
            source: "ECCC".into(), event: "Snowfall Warning".into(), severity: "severe".into(),
            areas: "Winnipeg".into(), headline: "Snowfall - Winnipeg".into(),
            description: String::new(), instruction: String::new(), expires: String::new(), ends: String::new(),
        }];
        let c = ctx(&loc, &w, &alerts, None);
        let fl = flags(&c);
        assert_eq!(fl[0].level, FlagLevel::Warning);
        assert!(fl[0].title.contains("Snowfall Warning"));
        let b = build_rules_briefing(&c);
        assert!(b.headline.contains("Snowfall Warning"), "{}", b.headline);
    }

    #[test]
    fn commute_window_by_hour() {
        assert_eq!(commute_window(5).0, "Morning commute");
        assert_eq!(commute_window(8), ("Morning commute", 7, 9));
        assert_eq!(commute_window(12), ("Evening commute", 16, 18));
        assert_eq!(commute_window(16), ("Evening commute, now", 16, 17));
        assert_eq!(commute_window(21).0, "Travel window");
    }

    #[test]
    fn imperial_units_in_text() {
        let (w, mut loc) = (weather(), SavedLocation::winnipeg());
        loc.country_code = "US".into();
        let c = ctx(&loc, &w, &[], None);
        let b = build_rules_briefing(&c);
        assert!(b.headline.contains("°F"), "{}", b.headline);
    }

    #[test]
    fn radar_hint_clear_and_at_location() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let view = RadarView::new(loc.latitude, loc.longitude, 2);
        let make = |at_loc: bool, track: Track, motion: Option<(f64, f64)>| -> crate::radar::RadarAnalysis {
            crate::radar::RadarAnalysis {
                view,
                frame_time: 0,
                is_forecast: false,
                frame_count: 3,
                frame_span_min: 20,
                coverage_pct: if at_loc { 30.0 } else { 0.0 },
                max_level: if at_loc { 3 } else { 0 },
                at_location_level: if at_loc { 2 } else { 0 },
                nearest_km: if at_loc { Some(0.0) } else { None },
                nearest_bearing_deg: None,
                motion_dir_deg: motion.map(|m| m.0),
                motion_speed_kmh: motion.map(|m| m.1),
                precip_distance_km: None,
                precip_eta_min: Some(0.0),
                track,
            }
        };
        let clear = make(false, Track::None, None);
        let c = ctx(&loc, &w, &[], Some(&clear));
        assert!(radar_hint(&c).contains("No precipitation on radar"), "{}", radar_hint(&c));
        let wet = make(true, Track::AtLocation, Some((45.0, 30.0)));
        let c = ctx(&loc, &w, &[], Some(&wet));
        let h = radar_hint(&c);
        assert!(h.contains("Precipitation over Winnipeg now"), "{h}");
        assert!(h.contains("moving northeast at 30 km/h"), "{h}");
        assert!(h.contains("moderate"), "{h}");
    }

    #[test]
    fn so_far_flags_are_valid_json_for_model() {
        // Sanity: tool outputs round-trip through JSON.
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let v = tools::call(&c, "compute_trends", &json!({"hours": 12})).unwrap();
        assert!(serde_json::from_str::<Value>(&v.to_string()).is_ok());
    }

    #[test]
    fn changes_text_reports_deltas_and_first_refresh() {
        use crate::ai::history::Sample;
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let base = ctx(&loc, &w, &[], None);
        assert!(changes_text(&base).contains("First refresh for Winnipeg"), "{}", changes_text(&base));
        let mut prev = Sample::from_weather(&w, w.now_unix() - 3600);
        prev.temp_c -= 3.0;
        prev.wind_kmh -= 8.0;
        prev.pressure_hpa += 2.0;
        prev.code = 3;
        let c = ToolContext { previous: Some(&prev), ..ctx(&loc, &w, &[], None) };
        let t = changes_text(&c);
        assert!(t.starts_with("Since last refresh (1 h 00 min ago):"), "{t}");
        assert!(t.contains("temperature +3.0°C"), "{t}");
        assert!(t.contains("wind +8 km/h"), "{t}");
        assert!(t.contains("pressure -2.0 hPa"), "{t}");
        assert!(t.contains("conditions"), "{t}");
        // Identical snapshot -> no significant change.
        let same = Sample::from_weather(&w, w.now_unix() - 600);
        let c_same = ToolContext { previous: Some(&same), ..ctx(&loc, &w, &[], None) };
        assert!(changes_text(&c_same).contains("No significant change since last refresh"), "{}", changes_text(&c_same));
    }

    #[test]
    fn history_text_detects_trends_over_cached_samples() {
        use crate::ai::history::{History, Sample};
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        // Without history the text says there are no samples yet.
        assert!(history_text(&ctx(&loc, &w, &[], None)).contains("no saved samples"));
        let mut h = History::default();
        let mut s1 = Sample::from_weather(&w, 1000);
        s1.temp_c = -15.0;
        s1.pressure_hpa = 1012.0;
        let mut s2 = Sample::from_weather(&w, 1000 + 2 * 3600);
        s2.temp_c = -11.0;
        s2.pressure_hpa = 1008.0;
        s2.wind_kmh = s1.wind_kmh + 9.0;
        s2.precip_mm = 0.7;
        h.record(&loc.key(), s1);
        h.record(&loc.key(), s2);
        let c = ToolContext { history: Some(&h), ..ctx(&loc, &w, &[], None) };
        let t = history_text(&c);
        assert!(t.contains("History (2 samples over 2 h 00 min)"), "{t}");
        assert!(t.contains("temperature rising from -15°C to -11°C"), "{t}");
        assert!(t.contains("pressure falling"), "{t}");
        assert!(t.contains("wind +9 km/h"), "{t}");
        assert!(t.contains("precipitation"), "{t}");
    }

    #[test]
    fn radar_hint_states_nowcast_confidence_and_reasons() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let view = RadarView::new(loc.latitude, loc.longitude, 2);
        let an = crate::radar::RadarAnalysis {
            view,
            frame_time: 0,
            is_forecast: false,
            frame_count: 6,
            frame_span_min: 40,
            coverage_pct: 10.0,
            max_level: 3,
            at_location_level: 0,
            nearest_km: Some(15.0),
            nearest_bearing_deg: Some(250.0),
            motion_dir_deg: Some(45.0),
            motion_speed_kmh: Some(30.0),
            precip_distance_km: Some(12.0),
            precip_eta_min: Some(24.0),
            track: Track::Likely,
        };
        let c = ctx(&loc, &w, &[], Some(&an));
        let h = radar_hint(&c);
        assert!(h.contains("likely to arrive in about 24 min"), "{h}");
        assert!(h.contains("Nowcast confidence HIGH"), "{h}");
        assert!(h.contains("reasons") == false && h.contains("6 frames"), "{h}");
        assert!(h.contains("track lines up"), "{h}");
    }
}
