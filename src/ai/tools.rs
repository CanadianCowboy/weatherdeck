//! Tool registry: the single data interface that the built-in intelligence
//! layer works through. Every tool has a name, a description, a JSON-schema
//! style parameter description and a handler. The rule engine calls tools
//! directly; the optional model backend receives the same tool output as a
//! digest. Adding a tool here makes it available to both.

use serde_json::{json, Value};

use crate::ai::history::{History, Sample};
use crate::api::alerts::{alert_meaning, sort_alerts_at, Alert};
use crate::api::open_meteo::{HourSlot, WeatherData};
use crate::config::SavedLocation;
use crate::crosscheck::{CheckStatus, CrossCheck};
use crate::sources::SourceInfo;
use crate::radar::{level_label, nowcast_confidence, RadarAnalysis, Track};
use crate::units::{compass, Units};
use crate::wmo;

pub struct ToolContext<'a> {
    pub location: &'a SavedLocation,
    pub units: Units,
    pub weather: &'a WeatherData,
    pub alerts: &'a [Alert],
    pub alerts_note: Option<&'a str>,
    pub radar: Option<&'a RadarAnalysis>,
    /// Primary forecast source behind `weather` (official tier when available).
    pub source: Option<SourceInfo>,
    /// Official vs third-party cross-check computed by the rule layer.
    pub crosscheck: Option<&'a CrossCheck>,
    /// Source of the radar frames, when loaded.
    pub radar_source: Option<SourceInfo>,
    /// Current unix time (seconds).
    pub now_unix: i64,
    /// Cached refresh history for all saved locations (may be empty).
    pub history: Option<&'a History>,
    /// Snapshot from the previous refresh of this location, when available.
    pub previous: Option<&'a Sample>,
}

pub type ToolHandler = fn(&ToolContext, &Value) -> Result<Value, String>;

#[derive(Debug, Clone, Copy)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    pub parameters: fn() -> Value,
    pub handler: ToolHandler,
}

pub const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        name: "get_current",
        description: "Current observed conditions at the location: temperature, feels-like, humidity, wind, gusts, pressure, clouds and precipitation (metric units).",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_get_current,
    },
    ToolSpec {
        name: "get_forecast",
        description: "Hourly forecast for the next `hours` hours (1-48, default 12) and daily forecast for the next `days` days (1-7, default 7). Metric units.",
        parameters: || {
            json!({
                "type": "object",
                "properties": {
                    "hours": {"type": "integer", "minimum": 1, "maximum": 48, "default": 12},
                    "days": {"type": "integer", "minimum": 1, "maximum": 7, "default": 7}
                },
                "required": []
            })
        },
        handler: tool_get_forecast,
    },
    ToolSpec {
        name: "get_alerts",
        description: "Active official weather alerts for the location from NWS (US) or ECCC (Canada), sorted by urgency.",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_get_alerts,
    },
    ToolSpec {
        name: "get_radar_summary",
        description: "Summary of the live precipitation radar around the location: coverage, intensity, nearest precipitation, and its estimated motion (speed and direction).",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_get_radar_summary,
    },
    ToolSpec {
        name: "get_history",
        description: "Observed hourly weather for the past `hours` hours (1-24, default 12): temperature, precipitation, wind. Metric units.",
        parameters: || {
            json!({
                "type": "object",
                "properties": {
                    "hours": {"type": "integer", "minimum": 1, "maximum": 24, "default": 12}
                },
                "required": []
            })
        },
        handler: tool_get_history,
    },
    ToolSpec {
        name: "compute_trends",
        description: "Computed trends over the next `hours` hours (1-24, default 12): temperature change, precipitation totals, wind and gust peaks, minimum visibility, UV peak.",
        parameters: || {
            json!({
                "type": "object",
                "properties": {
                    "hours": {"type": "integer", "minimum": 1, "maximum": 24, "default": 12}
                },
                "required": []
            })
        },
        handler: tool_compute_trends,
    },
    ToolSpec {
        name: "get_refresh_changes",
        description: "What changed since the last refresh for this location: deltas in temperature, feels-like, wind, pressure, precipitation and conditions, with the time since the previous snapshot.",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_get_refresh_changes,
    },
    ToolSpec {
        name: "get_history_trends",
        description: "Trend over the cached refresh history for this location: sample count, time span, temperature trend and range, pressure and wind change, precipitation total.",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_get_history_trends,
    },
    ToolSpec {
        name: "cross_check_sources",
        description: "Official vs third-party source cross-check: per-field comparison (current temperature, feels-like, wind, precipitation, next-12h summary, radar coverage), disagreement flags, confidence score and which source is trusted and why.",
        parameters: || json!({"type": "object", "properties": {}, "required": []}),
        handler: tool_cross_check_sources,
    },
];

pub fn find(name: &str) -> Option<&'static ToolSpec> {
    TOOLS.iter().find(|t| t.name == name)
}

/// Call a tool by name.
pub fn call(ctx: &ToolContext, name: &str, args: &Value) -> Result<Value, String> {
    let spec = find(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
    (spec.handler)(ctx, args)
}

/// The catalog for display or for a model prompt.
pub fn catalog() -> Value {
    Value::Array(
        TOOLS
            .iter()
            .map(|t| json!({"name": t.name, "description": t.description, "parameters": (t.parameters)()}))
            .collect(),
    )
}

fn arg_usize(args: &Value, key: &str, default: usize, min: usize, max: usize) -> usize {
    args.get(key).and_then(|v| v.as_u64()).map(|v| v as usize).unwrap_or(default).clamp(min, max)
}

fn hour_json(h: &HourSlot) -> Value {
    json!({
        "time": h.time.format("%Y-%m-%dT%H:%M").to_string(),
        "temp_c": round1(h.temp_c),
        "feels_c": round1(h.feels_c),
        "precip_prob": h.precip_prob,
        "precip_mm": round1(h.precip_mm),
        "rain_mm": round1(h.rain_mm),
        "snow_cm": round1(h.snow_cm),
        "code": h.code,
        "conditions": wmo::describe(h.code),
        "wind_kmh": round1(h.wind_kmh),
        "wind_dir": compass(h.wind_dir_deg),
        "gust_kmh": h.gust_kmh.map(round1),
        "visibility_km": h.visibility_m.map(|m| round1(m / 1000.0)),
        "uv": h.uv
    })
}

fn source_json(info: Option<SourceInfo>) -> Value {
    match info {
        Some(s) => json!({
            "name": s.name,
            "short": s.short,
            "tier": s.tier.label(),
            "tag": s.tag(),
        }),
        None => Value::Null,
    }
}

fn round1(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

fn tool_get_current(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    let c = &ctx.weather.current;
    Ok(json!({
        "source": source_json(ctx.source),
        "location": ctx.location.label(),
        "time_local": c.time.format("%Y-%m-%dT%H:%M").to_string(),
        "temp_c": round1(c.temp_c),
        "feels_c": round1(c.feels_c),
        "humidity_pct": c.humidity,
        "is_day": c.is_day,
        "conditions": wmo::describe(c.code),
        "code": c.code,
        "precip_mm": c.precip_mm,
        "rain_mm": c.rain_mm,
        "snow_cm": c.snow_cm,
        "cloud_pct": c.cloud_pct,
        "pressure_hpa": c.pressure_hpa,
        "wind_kmh": round1(c.wind_kmh),
        "wind_dir_deg": c.wind_dir_deg,
        "wind_dir": compass(c.wind_dir_deg),
        "gust_kmh": c.gust_kmh.map(round1)
    }))
}

fn tool_get_forecast(ctx: &ToolContext, args: &Value) -> Result<Value, String> {
    let hours = arg_usize(args, "hours", 12, 1, 48);
    let days = arg_usize(args, "days", 7, 1, 7);
    let hourly: Vec<Value> = ctx.weather.next_hours(hours).iter().map(hour_json).collect();
    let daily: Vec<Value> = ctx
        .weather
        .upcoming_days()
        .into_iter()
        .take(days)
        .map(|d| {
            json!({
                "date": d.date.format("%Y-%m-%d").to_string(),
                "conditions": wmo::describe(d.code),
                "code": d.code,
                "tmax_c": round1(d.tmax_c),
                "tmin_c": round1(d.tmin_c),
                "precip_sum_mm": round1(d.precip_sum_mm),
                "rain_sum_mm": round1(d.rain_sum_mm),
                "snow_sum_cm": round1(d.snow_sum_cm),
                "precip_prob_max": d.precip_prob_max,
                "wind_max_kmh": round1(d.wind_max_kmh),
                "gust_max_kmh": d.gust_max_kmh.map(round1),
                "uv_max": d.uv_max,
                "sunrise": d.sunrise,
                "sunset": d.sunset
            })
        })
        .collect();
    Ok(json!({"source": source_json(ctx.source), "hours": hourly, "days": daily}))
}

fn tool_get_alerts(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    let now = ctx.now_unix;
    let mut ranked: Vec<Alert> = ctx.alerts.to_vec();
    sort_alerts_at(&mut ranked, now);
    let alerts: Vec<Value> = ranked
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let ends_in = a.ends_unix().map(|t| (t - now) / 60);
            json!({
                "priority": i + 1,
                "source": a.source,
                "event": a.event,
                "severity": a.severity,
                "rank": a.rank(),
                "areas": a.areas,
                "headline": a.headline,
                "expires": a.expires,
                "ends": a.ends,
                "ends_in_minutes": ends_in,
                "time_note": a.time_phrase(now),
                "meaning": alert_meaning(a, ctx.units),
                "instruction": a.instruction
            })
        })
        .collect();
    Ok(json!({"source": source_json(ctx.source), "count": alerts.len(), "alerts": alerts, "note": ctx.alerts_note}))
}

fn tool_get_radar_summary(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    let Some(r) = ctx.radar else {
        return Ok(json!({"available": false, "reason": "radar frames not loaded yet"}));
    };
    let nc = nowcast_confidence(r);
    Ok(json!({
        "available": true,
        "nowcast": {
            "confidence": nc.label,
            "score": nc.score,
            "reasons": nc.reasons,
            "track_summary": nc.track_line,
        },
        "source": source_json(ctx.radar_source),
        "frame_time_unix": r.frame_time,
        "is_forecast_frame": r.is_forecast,
        "frame_count": r.frame_count,
        "frame_span_minutes": r.frame_span_min,
        "view_span_km": round1(r.view.width_km(96)),
        "coverage_pct": round1(r.coverage_pct),
        "max_level": r.max_level,
        "max_intensity": level_label(r.max_level),
        "at_location_level": r.at_location_level,
        "at_location_intensity": level_label(r.at_location_level),
        "nearest_precip_km": r.nearest_km.map(round1),
        "nearest_precip_dir": r.nearest_bearing_deg.map(compass),
        "motion_dir_deg": r.motion_dir_deg.map(round1),
        "motion_dir": r.motion_dir_deg.map(compass),
        "motion_speed_kmh": r.motion_speed_kmh.map(round1),
        "track": match r.track {
            Track::None => "none",
            Track::AtLocation => "at_location",
            Track::Likely => "likely_to_arrive",
            Track::Possible => "possible",
            Track::Unlikely => "unlikely",
        },
        "distance_to_location_km": r.precip_distance_km.map(round1),
        "eta_minutes": r.precip_eta_min.map(|m| m.round())
    }))
}

fn tool_get_history(ctx: &ToolContext, args: &Value) -> Result<Value, String> {
    let hours = arg_usize(args, "hours", 12, 1, 24);
    let hourly: Vec<Value> = ctx.weather.past_hours(hours).iter().map(hour_json).collect();
    Ok(json!({"hours": hourly}))
}

fn tool_compute_trends(ctx: &ToolContext, args: &Value) -> Result<Value, String> {
    let hours = arg_usize(args, "hours", 12, 1, 24);
    let slots = ctx.weather.next_hours(hours);
    if slots.is_empty() {
        return Err("No hourly forecast available".into());
    }
    let first = &slots[0];
    let last = &slots[slots.len() - 1];
    let temp_change = last.temp_c - first.temp_c;
    let temp_min = slots.iter().map(|s| s.temp_c).fold(f64::INFINITY, f64::min);
    let temp_max = slots.iter().map(|s| s.temp_c).fold(f64::NEG_INFINITY, f64::max);
    let feels_min = slots.iter().map(|s| s.feels_c).fold(f64::INFINITY, f64::min);
    let feels_max = slots.iter().map(|s| s.feels_c).fold(f64::NEG_INFINITY, f64::max);
    let trend = if temp_change <= -1.5 {
        "falling"
    } else if temp_change >= 1.5 {
        "rising"
    } else {
        "steady"
    };
    let precip_total: f64 = slots.iter().map(|s| s.precip_mm).sum();
    let rain_total: f64 = slots.iter().map(|s| s.rain_mm).sum();
    let snow_total: f64 = slots.iter().map(|s| s.snow_cm).sum();
    let max_prob = slots.iter().filter_map(|s| s.precip_prob).fold(f64::NAN, f64::max);
    let wet_hours: Vec<String> = slots
        .iter()
        .filter(|s| s.precip_prob.unwrap_or(0.0) >= 40.0 || s.precip_mm >= 0.1 || s.snow_cm >= 0.1)
        .map(|s| s.time.format("%H:%M").to_string())
        .collect();
    let max_rain_hour = slots.iter().map(|s| s.rain_mm).fold(0.0f64, f64::max);
    let max_snow_hour = slots.iter().map(|s| s.snow_cm).fold(0.0f64, f64::max);
    let (max_wind_kmh, max_gust_kmh) = slots.iter().fold((0.0f64, 0.0f64), |(w, g), s| {
        (w.max(s.wind_kmh), g.max(s.gust_kmh.unwrap_or(0.0)))
    });
    let wind_dir_at_max = slots
        .iter()
        .max_by(|a, b| a.wind_kmh.partial_cmp(&b.wind_kmh).unwrap_or(std::cmp::Ordering::Equal))
        .map(|s| compass(s.wind_dir_deg))
        .unwrap_or("N");
    let min_vis_km = slots.iter().filter_map(|s| s.visibility_m).fold(f64::INFINITY, f64::min);
    let max_uv = slots.iter().filter_map(|s| s.uv).fold(0.0f64, f64::max);
    let freezing_hours: Vec<String> = slots
        .iter()
        .filter(|s| wmo::is_freezing(s.code))
        .map(|s| s.time.format("%H:%M").to_string())
        .collect();
    let thunder_hours: Vec<String> = slots
        .iter()
        .filter(|s| wmo::is_thunder(s.code))
        .map(|s| s.time.format("%H:%M").to_string())
        .collect();

    Ok(json!({
        "source": source_json(ctx.source),
        "hours": slots.len(),
        "period_start": first.time.format("%H:%M").to_string(),
        "period_end": last.time.format("%H:%M").to_string(),
        "temp_start_c": round1(first.temp_c),
        "temp_end_c": round1(last.temp_c),
        "temp_change_c": round1(temp_change),
        "temp_min_c": round1(temp_min),
        "temp_max_c": round1(temp_max),
        "temp_trend": trend,
        "feels_min_c": round1(feels_min),
        "feels_max_c": round1(feels_max),
        "precip_total_mm": round1(precip_total),
        "rain_total_mm": round1(rain_total),
        "snow_total_cm": round1(snow_total),
        "max_rain_hour_mm": round1(max_rain_hour),
        "max_snow_hour_cm": round1(max_snow_hour),
        "max_precip_prob": if max_prob.is_nan() { Value::Null } else { json!(round1(max_prob)) },
        "wet_hours": wet_hours,
        "max_wind_kmh": round1(max_wind_kmh),
        "wind_dir_at_max": wind_dir_at_max,
        "max_gust_kmh": round1(max_gust_kmh),
        "min_visibility_km": if min_vis_km.is_finite() { json!(round1(min_vis_km)) } else { Value::Null },
        "max_uv": round1(max_uv),
        "freezing_hours": freezing_hours,
        "thunder_hours": thunder_hours,
        "sunrise": ctx.weather.today().map(|d| d.sunrise.clone()).unwrap_or_default(),
        "sunset": ctx.weather.today().map(|d| d.sunset.clone()).unwrap_or_default()
    }))
}

fn tool_get_refresh_changes(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    Ok(json!({
        "available": ctx.previous.is_some(),
        "previous_at_unix": ctx.previous.map(|p| p.at_unix),
        "text": crate::ai::rules::changes_text(ctx),
    }))
}

fn tool_get_history_trends(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    let key = ctx.location.key();
    let saved = ctx.history.map(|h| h.samples(&key).len()).unwrap_or(0);
    let trend = ctx.history.and_then(|h| h.trend(&key));
    let text = crate::ai::rules::history_text(ctx);
    match trend {
        Some(t) => Ok(json!({
            "available": true,
            "samples": t.samples,
            "span_minutes": t.span_min,
            "temp_start_c": round1(t.temp_start_c),
            "temp_latest_c": round1(t.temp_latest_c),
            "temp_change_c": round1(t.temp_change_c),
            "temp_min_c": round1(t.temp_min_c),
            "temp_max_c": round1(t.temp_max_c),
            "temp_trend": t.temp_trend,
            "pressure_change_hpa": round1(t.pressure_change_hpa),
            "pressure_trend": t.pressure_trend,
            "wind_change_kmh": round1(t.wind_change_kmh),
            "wind_latest_kmh": round1(t.wind_latest_kmh),
            "precip_total_mm": round1(t.precip_total_mm),
            "text": text,
        })),
        None => Ok(json!({"available": false, "samples": saved, "text": text})),
    }
}

fn tool_cross_check_sources(ctx: &ToolContext, _args: &Value) -> Result<Value, String> {
    let Some(cc) = ctx.crosscheck else {
        return Ok(json!({"available": false, "reason": "cross-check not computed yet"}));
    };
    let fields: Vec<Value> = cc
        .fields
        .iter()
        .map(|f| {
            json!({
                "field": f.field,
                "official_value": f.official.map(round1),
                "third_party_value": f.third.map(round1),
                "delta": f.delta.map(round1),
                "unit": f.unit,
                "threshold": f.threshold,
                "status": f.status.tag(),
                "agree": f.status == CheckStatus::Agree,
                "disagree": f.status == CheckStatus::Disagree,
                "missing": f.status == CheckStatus::Missing,
                "note": f.note,
                "explanation": if f.status == CheckStatus::Disagree { crate::crosscheck::explain_field(f) } else { String::new() },
            })
        })
        .collect();
    let pref = match cc.preferred {
        Some(p) => json!({"name": p.name, "short": p.short, "tier": p.tier.label(), "tag": p.tag(), "is_official": p.tier == crate::sources::Tier::Official}),
        None => Value::Null,
    };
    Ok(json!({
        "available": true,
        "confidence": cc.confidence.label(),
        "score": cc.score,
        "single_source": cc.single_source,
        "preferred_source": pref,
        "reason": cc.reason,
        "reasons": cc.reasons,
        "summary": cc.summary,
        "agree": cc.agree,
        "disagree": cc.disagree,
        "missing": cc.missing,
        "compared": cc.compared(),
        "fields": fields,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast};

    fn weather() -> WeatherData {
        let text = include_str!("../../tests/fixtures/open_meteo_forecast.json");
        let raw: RawForecast = serde_json::from_str(text).unwrap();
        parse_forecast(&raw, 12_345).unwrap()
    }

    fn ctx<'a>(loc: &'a SavedLocation, w: &'a WeatherData, alerts: &'a [Alert], radar: Option<&'a RadarAnalysis>) -> ToolContext<'a> {
        ToolContext { location: loc, units: Units::for_location(crate::config::UnitsSetting::Auto, loc), weather: w, alerts, alerts_note: None, radar, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None }
    }

    #[test]
    fn registry_is_consistent() {
        let names: Vec<&str> = TOOLS.iter().map(|t| t.name).collect();
        for expected in [
            "get_current",
            "get_forecast",
            "get_alerts",
            "get_radar_summary",
            "get_history",
            "compute_trends",
            "get_refresh_changes",
            "get_history_trends",
            "cross_check_sources",
        ] {
            assert!(names.contains(&expected), "missing tool {expected}");
        }
        // Unique names, non-empty descriptions, valid parameter schemas.
        for (i, t) in TOOLS.iter().enumerate() {
            assert!(!t.description.is_empty());
            assert_eq!((t.parameters)()["type"], "object");
            for other in &TOOLS[i + 1..] {
                assert_ne!(t.name, other.name);
            }
        }
        assert_eq!(catalog().as_array().unwrap().len(), TOOLS.len());
    }

    #[test]
    fn unknown_tool_is_an_error() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        assert!(call(&c, "nope", &json!({})).unwrap_err().contains("Unknown tool"));
    }

    #[test]
    fn current_and_forecast_tools() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let cur = call(&c, "get_current", &json!({})).unwrap();
        assert_eq!(cur["temp_c"], -12.3);
        assert_eq!(cur["wind_dir"], "NW");
        assert_eq!(cur["conditions"], "Mainly clear");

        let fc = call(&c, "get_forecast", &json!({"hours": 6, "days": 3})).unwrap();
        assert_eq!(fc["hours"].as_array().unwrap().len(), 6);
        assert_eq!(fc["days"].as_array().unwrap().len(), 3);
        assert_eq!(fc["hours"][0]["time"], "2026-12-24T06:00");

        // Out-of-range arguments are clamped, not rejected.
        let fc = call(&c, "get_forecast", &json!({"hours": 999, "days": 0})).unwrap();
        assert_eq!(fc["hours"].as_array().unwrap().len(), 48);
        assert_eq!(fc["days"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn history_returns_past_hours() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let h = call(&c, "get_history", &json!({"hours": 6})).unwrap();
        let hours = h["hours"].as_array().unwrap();
        assert_eq!(hours.len(), 6);
        assert_eq!(hours[5]["time"], "2026-12-24T05:00");
    }

    #[test]
    fn trends_are_consistent_with_forecast() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let t = call(&c, "compute_trends", &json!({"hours": 12})).unwrap();
        assert_eq!(t["hours"], 12);
        let fc = call(&c, "get_forecast", &json!({"hours": 12})).unwrap();
        let first = fc["hours"][0]["temp_c"].as_f64().unwrap();
        let last = fc["hours"][11]["temp_c"].as_f64().unwrap();
        assert!((t["temp_start_c"].as_f64().unwrap() - first).abs() < 0.11);
        assert!((t["temp_end_c"].as_f64().unwrap() - last).abs() < 0.11);
        assert!((t["temp_change_c"].as_f64().unwrap() - (last - first)).abs() < 0.25);
        assert!(["falling", "rising", "steady"].contains(&t["temp_trend"].as_str().unwrap()));
        assert!(t["max_gust_kmh"].as_f64().unwrap() >= t["max_wind_kmh"].as_f64().unwrap());
    }

    #[test]
    fn cross_check_tool_reports_fields_and_verdict() {
        use crate::crosscheck::compare_forecasts;
        use crate::sources::{ForecastSource, SourceId};
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        // Without a cross-check the tool says so.
        let c = ctx(&loc, &w, &[], None);
        let none = call(&c, "cross_check_sources", &json!({})).unwrap();
        assert_eq!(none["available"], false);
        // Official = Open-Meteo fixture with wind 20 km/h higher -> one field disagrees.
        let mut official = w.clone();
        official.current.wind_kmh += 20.0;
        let cc = compare_forecasts(
            &ForecastSource { source: SourceId::Nws.info(), data: official, stale: false },
            &ForecastSource { source: SourceId::OpenMeteo.info(), data: w.clone(), stale: false },
            None,
            0,
        );
        let c = ToolContext { crosscheck: Some(&cc), source: Some(SourceId::Nws.info()), ..ctx(&loc, &w, &[], None) };
        let v = call(&c, "cross_check_sources", &json!({})).unwrap();
        assert_eq!(v["available"], true);
        assert_eq!(v["disagree"], 1);
        assert_eq!(v["preferred_source"]["tag"], "NWS·OFF");
        let wind = v["fields"].as_array().unwrap().iter().find(|f| f["field"] == "wind speed").unwrap();
        assert_eq!(wind["status"], "DISAGREE");
        assert_eq!(wind["disagree"], true);
        let cur = call(&c, "get_current", &json!({})).unwrap();
        assert_eq!(cur["source"]["tier"], "OFFICIAL");
        assert_eq!(cur["source"]["tag"], "NWS·OFF");
    }

    #[test]
    fn radar_tool_without_radar_and_alerts_tool() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let alerts = vec![Alert {
            source: "ECCC".into(), event: "Snowfall Warning".into(), severity: "severe".into(),
            areas: "Winnipeg".into(), headline: "Snowfall - Winnipeg".into(),
            description: String::new(), instruction: String::new(), expires: String::new(), ends: String::new(),
        }];
        let c = ctx(&loc, &w, &alerts, None);
        let r = call(&c, "get_radar_summary", &json!({})).unwrap();
        assert_eq!(r["available"], false);
        let a = call(&c, "get_alerts", &json!({})).unwrap();
        assert_eq!(a["count"], 1);
        assert_eq!(a["alerts"][0]["event"], "Snowfall Warning");
    }

    #[test]
    fn alert_tool_ranks_by_time_and_includes_meaning() {
        use crate::api::alerts::parse_time_unix;
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let mk = |event: &str, sev: &str, ends: &str| Alert {
            source: "ECCC".into(), event: event.into(), severity: sev.into(), areas: "Winnipeg".into(),
            headline: format!("{event} - Winnipeg"), description: String::new(), instruction: String::new(),
            expires: ends.into(), ends: ends.into(),
        };
        let alerts = vec![
            mk("Snowfall Warning", "severe", "2026-12-25T12:00:00Z"),
            mk("Winter Storm Warning", "severe", "2026-12-24T18:00:00Z"),
            mk("Extreme Cold Warning", "extreme", "2026-12-26T12:00:00Z"),
        ];
        let now = parse_time_unix("2026-12-24T12:00:00Z").unwrap();
        let c = ToolContext { now_unix: now, ..ctx(&loc, &w, &alerts, None) };
        let v = call(&c, "get_alerts", &json!({})).unwrap();
        assert_eq!(v["alerts"][0]["event"], "Extreme Cold Warning");
        assert_eq!(v["alerts"][1]["event"], "Winter Storm Warning");
        assert_eq!(v["alerts"][2]["event"], "Snowfall Warning");
        assert_eq!(v["alerts"][0]["priority"], 1);
        assert_eq!(v["alerts"][1]["time_note"], "ends in 6 h 00 min");
        assert!(v["alerts"][2]["meaning"].as_str().unwrap().contains("slippery"));
    }

    #[test]
    fn radar_tool_reports_nowcast_confidence_and_track() {
        use crate::radar::{RadarView, Track};
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let view = RadarView::new(loc.latitude, loc.longitude, 2);
        let an = RadarAnalysis {
            view, frame_time: 1000, is_forecast: false, frame_count: 6, frame_span_min: 40,
            coverage_pct: 10.0, max_level: 3, at_location_level: 0, nearest_km: Some(15.0),
            nearest_bearing_deg: Some(250.0), motion_dir_deg: Some(45.0), motion_speed_kmh: Some(30.0),
            precip_distance_km: Some(12.0), precip_eta_min: Some(24.0), track: Track::Likely,
        };
        let c = ctx(&loc, &w, &[], Some(&an));
        let r = call(&c, "get_radar_summary", &json!({})).unwrap();
        assert_eq!(r["nowcast"]["confidence"], "HIGH");
        assert!(r["nowcast"]["score"].as_u64().unwrap() >= 70);
        assert!(r["nowcast"]["track_summary"].as_str().unwrap().contains("ETA 24 min"));
        assert!(r["nowcast"]["reasons"].as_array().unwrap().len() >= 3);
    }

    #[test]
    fn changes_and_history_tools() {
        use crate::ai::history::{History, Sample};
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let c = ctx(&loc, &w, &[], None);
        let ch = call(&c, "get_refresh_changes", &json!({})).unwrap();
        assert_eq!(ch["available"], false);
        assert!(ch["text"].as_str().unwrap().contains("First refresh"));
        let ht = call(&c, "get_history_trends", &json!({})).unwrap();
        assert_eq!(ht["available"], false);

        let mut h = History::default();
        let t0 = w.now_unix() - 3600;
        let mut s1 = Sample::from_weather(&w, t0);
        s1.temp_c = -15.0;
        let mut s2 = Sample::from_weather(&w, t0 + 3600);
        s2.temp_c = -12.0;
        h.record(&loc.key(), s1.clone());
        h.record(&loc.key(), s2);
        let c = ToolContext { history: Some(&h), previous: Some(&s1), ..ctx(&loc, &w, &[], None) };
        let ch = call(&c, "get_refresh_changes", &json!({})).unwrap();
        assert_eq!(ch["available"], true);
        assert!(ch["text"].as_str().unwrap().contains("temperature +2.7°C"), "{}", ch["text"]);
        let ht = call(&c, "get_history_trends", &json!({})).unwrap();
        assert_eq!(ht["available"], true);
        assert_eq!(ht["samples"], 2);
        assert_eq!(ht["temp_trend"], "rising");
        assert_eq!(ht["span_minutes"], 60);
        assert!(ht["text"].as_str().unwrap().contains("temperature rising"));
    }
}
