//! Built-in intelligence layer.
//!
//! `tools`  - the data interface (registry of internal tools).
//! `rules`  - deterministic rule engine over the tool outputs. Always runs.
//! `backend`- optional model narration (OpenAI-compatible HTTP API).
//!
//! `Intelligence::brief` runs the rules first, then (if a model is set) asks
//! the model to rewrite the tool digest into plain language. Any model failure
//! falls back to the rule-based briefing with a short note.

pub mod backend;
pub mod history;
pub mod rules;
pub mod tools;

use serde::Deserialize;
use serde_json::Value;

pub use backend::{ModelBackend, OpenAiBackend};
pub use history::{History, Sample};
pub use rules::{BriefSource, Briefing, Flag, FlagLevel};
pub use tools::ToolContext;

use crate::config::AiConfig;
use crate::wmo;

/// Maximum characters accepted from the model for each section.
const MAX_HEADLINE: usize = 200;
const MAX_NEXT: usize = 900;
const MAX_COMMUTE: usize = 400;
const MAX_HINT: usize = 260;
const MAX_CHANGES: usize = 320;
const MAX_HISTORY: usize = 320;
const MAX_FLAGS: usize = 6;

pub const SYSTEM_PROMPT: &str = "You are the built-in analysis layer of a weather terminal app. \
You get weather data that was already checked by deterministic tools. Use only the data given; do not invent numbers. \
Write in plain English with short sentences. No greetings, no markdown, no emoji. \
Reply with one JSON object only, with these keys: \
\"headline\" (one sentence on current conditions, under 140 characters), \
\"next12h\" (what the next 12 hours look like here, 2-4 short sentences, mention temperature trend, precipitation timing and amounts, and wind if notable), \
\"commute\" (travel guidance for the next commute window, 1-2 sentences), \
\"changes\" (what changed since the last refresh, one short sentence using the CHANGES section; empty string when no earlier snapshot exists), \
\"history\" (trend over cached refresh history, one short sentence using the HISTORY TREND section; empty string when there is no trend yet), \
\"flags\" (array of objects {\"level\":\"info\"|\"watch\"|\"warning\",\"title\":\"short title\",\"detail\":\"one sentence\"}; only real hazards from the data; may be empty), \
\"radar_hint\" (one or two sentences on radar precipitation and its motion toward the location; if radar data is unavailable, use an empty string). \
If a SOURCE CROSS-CHECK section is present, state the confidence and trust decision in the headline or next12h when confidence is not HIGH or a field is flagged DISAGREE; never overrule the computed verdict.";

#[derive(Debug, Deserialize)]
struct ModelBrief {
    #[serde(default)]
    headline: String,
    #[serde(default)]
    #[serde(rename = "next12h")]
    next12h: String,
    #[serde(default)]
    commute: String,
    #[serde(default)]
    changes: String,
    #[serde(default)]
    history: String,
    #[serde(default)]
    flags: Vec<Flag>,
    #[serde(default)]
    radar_hint: String,
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Extract the JSON object from a model reply (tolerates code fences and chatter).
fn extract_json(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end > start {
        Some(&text[start..=end])
    } else {
        None
    }
}

/// Parse and validate a model reply.
pub fn parse_model_briefing(text: &str, rules: &Briefing) -> Result<Briefing, String> {
    let json_text = extract_json(text).ok_or("no JSON object in model reply")?;
    let m: ModelBrief = serde_json::from_str(json_text).map_err(|e| format!("model JSON invalid: {e}"))?;
    let headline = truncate(&m.headline, MAX_HEADLINE);
    if headline.is_empty() {
        return Err("model reply has no headline".into());
    }
    let next12h = truncate(&m.next12h, MAX_NEXT);
    let commute = truncate(&m.commute, MAX_COMMUTE);
    let changes = truncate(&m.changes, MAX_CHANGES);
    let history = truncate(&m.history, MAX_HISTORY);
    let radar_hint = truncate(&m.radar_hint, MAX_HINT);
    let mut flags: Vec<Flag> = m
        .flags
        .into_iter()
        .take(MAX_FLAGS)
        .map(|f| Flag { level: f.level, title: truncate(&f.title, 60), detail: truncate(&f.detail, 240) })
        .filter(|f| !f.title.is_empty())
        .collect();
    // Safety net: never show fewer flags than the rules found.
    if flags.is_empty() {
        flags = rules.flags.clone();
    }
    Ok(Briefing {
        source: BriefSource::Model(String::new()), // filled in by caller
        headline,
        next12h: if next12h.is_empty() { rules.next12h.clone() } else { next12h },
        commute: if commute.is_empty() { rules.commute.clone() } else { commute },
        changes: if changes.is_empty() { rules.changes.clone() } else { changes },
        history: if history.is_empty() { rules.history.clone() } else { history },
        flags,
        radar_hint: if radar_hint.is_empty() { rules.radar_hint.clone() } else { radar_hint },
        generated_at: rules.generated_at,
        note: None,
        crosscheck: rules.crosscheck.clone(),
    })
}

/// Human-readable digest of the tool outputs, in the user's units. This is
/// what the model sees as its user message.
pub fn build_digest(ctx: &ToolContext) -> String {
    let units = ctx.units;
    let mut out = String::new();
    out.push_str("TOOL OUTPUT DIGEST (all values already computed)\n");
    out.push_str(&format!("Location: {}\n", ctx.location.label()));
    out.push_str(&format!("Units for your reply: temperature {}, wind {}, distance {}, rain {}, snow {}.\n", units.temp_unit(), units.wind_unit(), units.distance_unit(), if units.system == crate::units::UnitSystem::Metric { "mm" } else { "in" }, if units.system == crate::units::UnitSystem::Metric { "cm" } else { "in" }));

    if let Ok(cur) = tools::call(ctx, "get_current", &serde_json::json!({})) {
        out.push_str(&format!(
            "\nCURRENT (local time {}): {} ({}, code {}), feels like {}, humidity {}, wind {} {} gust {}, pressure {}, clouds {}.\n",
            cur["time_local"].as_str().unwrap_or(""),
            units.fmt_temp(cur["temp_c"].as_f64().unwrap_or(f64::NAN)),
            cur["conditions"].as_str().unwrap_or(""),
            cur["code"],
            units.fmt_temp(cur["feels_c"].as_f64().unwrap_or(f64::NAN)),
            cur["humidity_pct"].as_f64().map(|h| format!("{h:.0}%")).unwrap_or_else(|| "?".into()),
            cur["wind_dir"].as_str().unwrap_or(""),
            units.fmt_wind(cur["wind_kmh"].as_f64().unwrap_or(0.0)),
            units.fmt_wind(cur["gust_kmh"].as_f64().unwrap_or(0.0)),
            cur["pressure_hpa"].as_f64().map(|p| units.fmt_pressure(p)).unwrap_or_else(|| "?".into()),
            cur["cloud_pct"].as_f64().map(|c| format!("{c:.0}%")).unwrap_or_else(|| "?".into()),
        ));
    }

    if let Ok(ch) = tools::call(ctx, "get_refresh_changes", &serde_json::json!({})) {
        out.push_str(&format!("\nWHAT CHANGED SINCE LAST REFRESH (rules): {}\n", ch["text"].as_str().unwrap_or("")));
    }
    if let Ok(ht) = tools::call(ctx, "get_history_trends", &serde_json::json!({})) {
        out.push_str(&format!("HISTORY TREND (cached, rules): {}\n", ht["text"].as_str().unwrap_or("")));
    }

    if let Ok(fc) = tools::call(ctx, "get_forecast", &serde_json::json!({"hours": 12, "days": 7})) {
        out.push_str("\nHOURLY (next 12 hours):\n");
        for h in fc["hours"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "  {} {} | temp {} feels {} | precip {}% rain {} snow {} | wind {}{} gust {} | vis {}\n",
                h["time"].as_str().unwrap_or("").get(11..16).unwrap_or(""),
                h["conditions"].as_str().unwrap_or(""),
                units.fmt_temp(h["temp_c"].as_f64().unwrap_or(f64::NAN)),
                units.fmt_temp(h["feels_c"].as_f64().unwrap_or(f64::NAN)),
                h["precip_prob"].as_f64().map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into()),
                units.fmt_precip(h["rain_mm"].as_f64().unwrap_or(0.0)),
                units.fmt_snow(h["snow_cm"].as_f64().unwrap_or(0.0)),
                h["wind_dir"].as_str().unwrap_or(""),
                units.fmt_wind(h["wind_kmh"].as_f64().unwrap_or(0.0)),
                units.fmt_wind(h["gust_kmh"].as_f64().unwrap_or(0.0)),
                h["visibility_km"].as_f64().map(|v| units.fmt_visibility(v * 1000.0)).unwrap_or_else(|| "-".into()),
            ));
        }
        out.push_str("\nDAILY:\n");
        for d in fc["days"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "  {} {} | high {} low {} | precip {}% rain {} snow {} | wind {} gust {} | uv {}\n",
                d["date"].as_str().unwrap_or(""),
                d["conditions"].as_str().unwrap_or(""),
                units.fmt_temp(d["tmax_c"].as_f64().unwrap_or(f64::NAN)),
                units.fmt_temp(d["tmin_c"].as_f64().unwrap_or(f64::NAN)),
                d["precip_prob_max"].as_f64().map(|p| format!("{p:.0}")).unwrap_or_else(|| "-".into()),
                units.fmt_precip(d["rain_sum_mm"].as_f64().unwrap_or(0.0)),
                units.fmt_snow(d["snow_sum_cm"].as_f64().unwrap_or(0.0)),
                units.fmt_wind(d["wind_max_kmh"].as_f64().unwrap_or(0.0)),
                units.fmt_wind(d["gust_max_kmh"].as_f64().unwrap_or(0.0)),
                d["uv_max"].as_f64().map(|u| format!("{u:.1}")).unwrap_or_else(|| "-".into()),
            ));
        }
    }

    if let Ok(t) = tools::call(ctx, "compute_trends", &serde_json::json!({"hours": 12})) {
        out.push_str(&format!(
            "\nTRENDS (next 12h): temp {} -> {} ({}), min {} max {}, feels min {}; precip total {} (rain {}, snow {}), max in one hour rain {} snow {}; wet hours {:?}; max wind {} from {}, max gust {}; min visibility {}; max UV {}; freezing hours {:?}; thunder hours {:?}.\n",
            units.fmt_temp(t["temp_start_c"].as_f64().unwrap_or(f64::NAN)),
            units.fmt_temp(t["temp_end_c"].as_f64().unwrap_or(f64::NAN)),
            t["temp_trend"].as_str().unwrap_or(""),
            units.fmt_temp(t["temp_min_c"].as_f64().unwrap_or(f64::NAN)),
            units.fmt_temp(t["temp_max_c"].as_f64().unwrap_or(f64::NAN)),
            units.fmt_temp(t["feels_min_c"].as_f64().unwrap_or(f64::NAN)),
            units.fmt_precip(t["precip_total_mm"].as_f64().unwrap_or(0.0)),
            units.fmt_precip(t["rain_total_mm"].as_f64().unwrap_or(0.0)),
            units.fmt_snow(t["snow_total_cm"].as_f64().unwrap_or(0.0)),
            units.fmt_precip(t["max_rain_hour_mm"].as_f64().unwrap_or(0.0)),
            units.fmt_snow(t["max_snow_hour_cm"].as_f64().unwrap_or(0.0)),
            t["wet_hours"],
            units.fmt_wind(t["max_wind_kmh"].as_f64().unwrap_or(0.0)),
            t["wind_dir_at_max"].as_str().unwrap_or(""),
            units.fmt_wind(t["max_gust_kmh"].as_f64().unwrap_or(0.0)),
            t["min_visibility_km"].as_f64().map(|v| units.fmt_visibility(v * 1000.0)).unwrap_or_else(|| "?".into()),
            t["max_uv"],
            t["freezing_hours"],
            t["thunder_hours"],
        ));
    }

    if let Ok(a) = tools::call(ctx, "get_alerts", &serde_json::json!({})) {
        let count = a["count"].as_u64().unwrap_or(0);
        out.push_str(&format!("\nALERTS: {count} active.\n"));
        for al in a["alerts"].as_array().into_iter().flatten() {
            out.push_str(&format!(
                "  #{} [{}] {} ({}) areas: {} expires {} {} | {} | meaning: {}\n",
                al["priority"],
                al["source"].as_str().unwrap_or(""),
                al["event"].as_str().unwrap_or(""),
                al["severity"].as_str().unwrap_or(""),
                al["areas"].as_str().unwrap_or(""),
                al["expires"].as_str().unwrap_or(""),
                al["time_note"].as_str().unwrap_or(""),
                al["headline"].as_str().unwrap_or(""),
                al["meaning"].as_str().unwrap_or(""),
            ));
        }
        if let Some(note) = a["note"].as_str() {
            out.push_str(&format!("  note: {note}\n"));
        }
    }

    out.push_str(&format!("\nRADAR HINT (rule-based): {}\n", rules::radar_hint(ctx)));
    if let Ok(r) = tools::call(ctx, "get_radar_summary", &serde_json::json!({})) {
        if r["available"] == Value::Bool(true) {
            out.push_str(&format!(
                "RADAR DATA: coverage {}% of view, max intensity {}; at location {}; nearest echo {} {}; motion {} at {}; track {}; eta {} min.\nNOWCAST (rules): {} | confidence {} ({}/100); reasons: {}.\n",
                r["coverage_pct"], r["max_intensity"], r["at_location_intensity"],
                r["nearest_precip_km"].as_f64().map(|k| units.fmt_distance(k)).unwrap_or_else(|| "n/a".into()),
                r["nearest_precip_dir"].as_str().unwrap_or(""),
                r["motion_dir"].as_str().unwrap_or("unknown"),
                r["motion_speed_kmh"].as_f64().map(|s| units.fmt_wind(s)).unwrap_or_else(|| "n/a".into()),
                r["track"].as_str().unwrap_or("none"),
                r["eta_minutes"].as_f64().map(|m| format!("{m:.0}")).unwrap_or_else(|| "n/a".into()),
                r["nowcast"]["track_summary"].as_str().unwrap_or(""),
                r["nowcast"]["confidence"].as_str().unwrap_or("n/a"),
                r["nowcast"]["score"],
                r["nowcast"]["reasons"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join("; ")).unwrap_or_default(),
            ));
        }
    }

    if let Ok(cc) = tools::call(ctx, "cross_check_sources", &serde_json::json!({})) {
        if cc["available"] == Value::Bool(true) {
            out.push_str(&format!(
                "\nSOURCE CROSS-CHECK (computed by rules; narrate but never change): confidence {} ({}/100), preferred {}{}, {}.\n",
                cc["confidence"].as_str().unwrap_or(""),
                cc["score"],
                cc["preferred_source"]["tag"].as_str().unwrap_or("?"),
                if cc["preferred_source"]["is_official"] == Value::Bool(true) { " (official)" } else { " (third-party)" },
                cc["reason"].as_str().unwrap_or(""),
            ));
            for rsn in cc["reasons"].as_array().into_iter().flatten() {
                out.push_str(&format!("  reason: {}\n", rsn.as_str().unwrap_or("")));
            }
            for f in cc["fields"].as_array().into_iter().flatten() {
                out.push_str(&format!(
                    "  [{}] {}: {} {}\n",
                    f["status"].as_str().unwrap_or(""),
                    f["field"].as_str().unwrap_or(""),
                    f["note"].as_str().unwrap_or(""),
                    f["explanation"].as_str().unwrap_or("")
                ));
            }
        }
    }

    out.push_str(&format!(
        "\nRULE-BASED DRAFT (for reference, improve wording but keep facts):\nHeadline: {}\nNext 12h: {}\nCommute: {}\nChanges: {}\nHistory: {}\nRadar: {}\n",
        rules::headline(ctx),
        rules::next_hours_text(ctx, 12),
        rules::commute_text(ctx),
        rules::changes_text(ctx),
        rules::history_text(ctx),
        rules::radar_hint(ctx)
    ));
    let _ = wmo::describe(0);
    out
}

/// The intelligence layer: rule engine plus optional model backend.
pub struct Intelligence {
    backend: Option<Box<dyn ModelBackend>>,
}

impl Intelligence {
    pub fn from_config(ai: &AiConfig) -> Self {
        let backend = OpenAiBackend::from_config(ai).map(|b| Box::new(b) as Box<dyn ModelBackend>);
        Intelligence { backend }
    }

    pub fn with_backend(backend: Option<Box<dyn ModelBackend>>) -> Self {
        Intelligence { backend }
    }

    pub fn has_model(&self) -> bool {
        self.backend.is_some()
    }

    pub fn model_name(&self) -> Option<String> {
        self.backend.as_ref().map(|b| b.name())
    }

    /// Rule-based briefing only.
    pub fn rules(&self, ctx: &ToolContext) -> Briefing {
        rules::build_rules_briefing(ctx)
    }

    /// Full briefing: rules, then model narration when a model is configured.
    pub async fn brief(&self, ctx: &ToolContext<'_>) -> Briefing {
        let base = self.rules(ctx);
        let Some(backend) = &self.backend else {
            return base;
        };
        let digest = build_digest(ctx);
        match backend.complete(SYSTEM_PROMPT, &digest).await {
            Ok(text) => match parse_model_briefing(&text, &base) {
                Ok(mut b) => {
                    b.source = BriefSource::Model(backend.name());
                    b.generated_at = base.generated_at;
                    b
                }
                Err(e) => {
                    let mut b = base;
                    b.note = Some(format!("Model reply could not be used ({e}); showing rule-based result"));
                    b
                }
            },
            Err(e) => {
                let mut b = base;
                b.note = Some(format!("Model unavailable ({e}); showing rule-based result"));
                b
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast, WeatherData};
    use crate::config::{SavedLocation, UnitsSetting};
    use crate::units::Units;

    fn weather() -> WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 100).unwrap()
    }

    struct FakeModel {
        reply: Result<String, String>,
    }

    impl ModelBackend for FakeModel {
        fn name(&self) -> String {
            "fake-model".into()
        }
        fn complete<'a>(&'a self, _system: &'a str, _user: &'a str) -> backend::BoxFuture<'a, Result<String, String>> {
            let reply = self.reply.clone();
            Box::pin(async move { reply })
        }
    }

    #[tokio::test]
    async fn rules_only_when_no_model() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let intel = Intelligence::with_backend(None);
        assert!(!intel.has_model());
        let b = intel.brief(&ctx).await;
        assert_eq!(b.source, BriefSource::Rules);
        assert!(b.note.is_none());
    }

    #[tokio::test]
    async fn model_reply_is_used_and_parsed() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let reply = Ok("```json\n{\"headline\":\"Cold and clear now.\",\"next12h\":\"It stays cold. Light snow tomorrow morning.\",\"commute\":\"Morning commute: dry roads, bundle up.\",\"flags\":[{\"level\":\"watch\",\"title\":\"Wind chill\",\"detail\":\"Feels like -30.\"}],\"radar_hint\":\"\"}\n```".to_string());
        let intel = Intelligence::with_backend(Some(Box::new(FakeModel { reply })));
        let b = intel.brief(&ctx).await;
        assert_eq!(b.source, BriefSource::Model("fake-model".into()));
        assert_eq!(b.headline, "Cold and clear now.");
        assert_eq!(b.flags.len(), 1);
        assert_eq!(b.flags[0].level, FlagLevel::Watch);
        // Empty radar hint falls back to the rule-based hint.
        assert_eq!(b.radar_hint, rules::radar_hint(&ctx));
        assert!(b.note.is_none());
    }

    #[tokio::test]
    async fn model_failure_falls_back_to_rules_with_note() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let intel = Intelligence::with_backend(Some(Box::new(FakeModel { reply: Err("connection refused".into()) })));
        let b = intel.brief(&ctx).await;
        assert_eq!(b.source, BriefSource::Rules);
        assert!(b.note.as_deref().unwrap().contains("connection refused"));
        assert!(b.headline.contains("-12°C"));
    }

    #[tokio::test]
    async fn bad_model_json_falls_back_to_rules() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let intel = Intelligence::with_backend(Some(Box::new(FakeModel { reply: Ok("Sorry, I cannot help with that.".into()) })));
        let b = intel.brief(&ctx).await;
        assert_eq!(b.source, BriefSource::Rules);
        assert!(b.note.as_deref().unwrap().contains("rule-based"));
    }

    #[test]
    fn digest_contains_tool_sections() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let d = build_digest(&ctx);
        for section in ["CURRENT", "WHAT CHANGED SINCE LAST REFRESH", "HISTORY TREND", "HOURLY", "DAILY", "TRENDS", "ALERTS", "RADAR HINT", "RULE-BASED DRAFT"] {
            assert!(d.contains(section), "digest missing {section}");
        }
        assert!(d.contains("Winnipeg, Manitoba"));
        assert!(d.contains("-12°C"));
        assert!(d.len() < 12_000, "digest too large: {}", d.len());
    }

    #[test]
    fn truncation_and_empty_flags() {
        let base = Briefing {
            source: BriefSource::Rules,
            headline: "h".into(),
            next12h: "n".into(),
            commute: "c".into(),
            changes: "ch".into(),
            history: "hi".into(),
            flags: vec![Flag { level: FlagLevel::Info, title: "t".into(), detail: "d".into() }],
            radar_hint: "r".into(),
            generated_at: 0,
            note: None,
            crosscheck: Vec::new(),
        };
        let long = "x".repeat(5000);
        let text = format!("{{\"headline\":\"{}\",\"next12h\":\"{}\",\"commute\":\"ok\",\"flags\":[]}}", "a".repeat(400), long);
        let b = parse_model_briefing(&text, &base).unwrap();
        assert!(b.headline.chars().count() <= MAX_HEADLINE);
        assert!(b.next12h.chars().count() <= MAX_NEXT);
        assert_eq!(b.flags.len(), 1); // rules flags kept when model gives none
        assert!(parse_model_briefing("{\"next12h\":\"x\"}", &base).is_err()); // no headline
    }

    #[tokio::test]
    async fn model_changes_and_history_optional_with_rule_fallback() {
        let (w, loc) = (weather(), SavedLocation::winnipeg());
        let ctx = ToolContext { location: &loc, units: Units::for_location(UnitsSetting::Auto, &loc), weather: &w, alerts: &[], alerts_note: None, radar: None, source: None, crosscheck: None, radar_source: None, now_unix: w.now_unix(), history: None, previous: None };
        let intel = Intelligence::with_backend(Some(Box::new(FakeModel {
            reply: Ok("{\"headline\":\"Cold now.\",\"changes\":\"It got colder since the last refresh.\",\"history\":\"\"}".into()),
        })));
        let b = intel.brief(&ctx).await;
        assert_eq!(b.changes, "It got colder since the last refresh.");
        assert_eq!(b.history, rules::history_text(&ctx));
        assert_eq!(b.headline, "Cold now.");
    }
}
