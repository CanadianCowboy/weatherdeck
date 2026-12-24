//! Source cross-check: compares official-tier data against third-party data
//! field by field, flags disagreements beyond thresholds, and decides which
//! source to trust. Pure computation; the optional model only narrates it.

use crate::api::open_meteo::WeatherData;
use crate::sources::{ForecastSource, SourceId, SourceInfo, Tier};

// Thresholds: beyond these, two sources disagree.
pub const TEMP_THRESHOLD_C: f64 = 2.0;
pub const FEELS_THRESHOLD_C: f64 = 3.0;
pub const WIND_THRESHOLD_KMH: f64 = 10.0;
pub const WIND_DIR_THRESHOLD_DEG: f64 = 45.0;
pub const PRECIP_NOW_THRESHOLD_MM: f64 = 1.0;
pub const MEAN_TEMP_12H_THRESHOLD_C: f64 = 2.5;
pub const RAIN_12H_THRESHOLD_MM: f64 = 2.0;
pub const SNOW_12H_THRESHOLD_CM: f64 = 2.0;
pub const PROB_12H_THRESHOLD_PCT: f64 = 30.0;
pub const GUST_12H_THRESHOLD_KMH: f64 = 15.0;
pub const RADAR_COVERAGE_THRESHOLD_PCT: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Agree,
    Disagree,
    Missing,
}

impl CheckStatus {
    pub fn tag(self) -> &'static str {
        match self {
            CheckStatus::Agree => "AGREE",
            CheckStatus::Disagree => "DISAGREE",
            CheckStatus::Missing => "N/A",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::High => "HIGH",
            Confidence::Medium => "MEDIUM",
            Confidence::Low => "LOW",
        }
    }
}

#[derive(Debug, Clone)]
pub struct FieldCheck {
    pub field: &'static str,
    pub official: Option<f64>,
    pub third: Option<f64>,
    pub delta: Option<f64>,
    pub unit: &'static str,
    pub threshold: f64,
    pub status: CheckStatus,
    /// Human-readable comparison, e.g. "official -11.1 vs third -8.4 (Δ +2.7 °C)".
    pub note: String,
}

/// Radar coverage comparison (official GeoMet mosaic vs third-party RainViewer).
#[derive(Debug, Clone, PartialEq)]
pub struct RadarCheck {
    pub official_source: SourceInfo,
    pub third_source: SourceInfo,
    pub official_pct: f64,
    pub third_pct: f64,
    pub delta_pct: f64,
    pub status: CheckStatus,
    pub note: String,
}

impl RadarCheck {
    pub fn as_field(&self) -> FieldCheck {
        FieldCheck {
            field: "radar coverage",
            official: Some(self.official_pct),
            third: Some(self.third_pct),
            delta: Some(self.delta_pct),
            unit: "%",
            threshold: RADAR_COVERAGE_THRESHOLD_PCT,
            status: self.status,
            note: self.note.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CrossCheck {
    pub official_source: Option<SourceInfo>,
    pub third_source: Option<SourceInfo>,
    pub fields: Vec<FieldCheck>,
    pub agree: usize,
    pub disagree: usize,
    pub missing: usize,
    pub confidence: Confidence,
    pub score: u8,
    /// Source that should be trusted as primary for this location.
    pub preferred: Option<SourceInfo>,
    /// Why that source is preferred.
    pub reason: String,
    /// Confidence reasons: what raised or lowered the score.
    pub reasons: Vec<String>,
    /// One-line verdict.
    pub summary: String,
    pub single_source: bool,
    pub computed_at: i64,
}

impl CrossCheck {
    pub fn confidence_label(&self) -> &'static str {
        self.confidence.label()
    }

    pub fn disagreements(&self) -> Vec<&FieldCheck> {
        self.fields.iter().filter(|f| f.status == CheckStatus::Disagree).collect()
    }

    pub fn compared(&self) -> usize {
        self.agree + self.disagree
    }

    pub fn preferred_is_official(&self) -> bool {
        self.preferred.map(|p| p.tier == Tier::Official).unwrap_or(false)
    }
}

fn opt(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

#[derive(Debug, Clone, Default)]
struct Snapshot {
    temp_c: Option<f64>,
    feels_c: Option<f64>,
    wind_kmh: Option<f64>,
    wind_dir_deg: Option<f64>,
    precip_now_mm: Option<f64>,
    mean_temp_12h: Option<f64>,
    rain_12h_mm: Option<f64>,
    snow_12h_cm: Option<f64>,
    prob_max_12h: Option<f64>,
    gust_max_12h: Option<f64>,
}

fn snapshot(w: &WeatherData) -> Snapshot {
    let c = &w.current;
    let next = w.next_hours(12);
    let mean = if next.is_empty() {
        None
    } else {
        let vals: Vec<f64> = next.iter().map(|h| h.temp_c).filter(|v| v.is_finite()).collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        }
    };
    let rain: f64 = next.iter().map(|h| h.rain_mm.max(0.0)).sum();
    let snow: f64 = next.iter().map(|h| h.snow_cm.max(0.0)).sum();
    let prob = next.iter().filter_map(|h| h.precip_prob).fold(None, |acc: Option<f64>, p| Some(acc.map(|a| a.max(p)).unwrap_or(p)));
    let gust = next.iter().filter_map(|h| h.gust_kmh).fold(None, |acc: Option<f64>, g| Some(acc.map(|a| a.max(g)).unwrap_or(g)));
    Snapshot {
        temp_c: opt(c.temp_c),
        feels_c: opt(c.feels_c),
        wind_kmh: opt(c.wind_kmh),
        wind_dir_deg: opt(c.wind_dir_deg),
        precip_now_mm: opt(c.precip_mm),
        mean_temp_12h: mean,
        rain_12h_mm: if next.is_empty() { None } else { Some(rain) },
        snow_12h_cm: if next.is_empty() { None } else { Some(snow) },
        prob_max_12h: prob,
        gust_max_12h: gust,
    }
}

fn fmt_val(v: f64, unit: &str) -> String {
    match unit {
        "°C" | "°" | "%" => format!("{:.0}{}", v, unit),
        "km/h" => format!("{:.0} {}", v, unit),
        _ => format!("{:.1} {}", v, unit),
    }
}

fn check_linear(
    field: &'static str,
    a: Option<f64>,
    b: Option<f64>,
    threshold: f64,
    unit: &'static str,
) -> FieldCheck {
    match (a, b) {
        (Some(av), Some(bv)) => {
            let delta = bv - av;
            let status = if delta.abs() <= threshold { CheckStatus::Agree } else { CheckStatus::Disagree };
            FieldCheck {
                field,
                official: Some(av),
                third: Some(bv),
                delta: Some(delta),
                unit,
                threshold,
                status,
                note: format!(
                    "official {} vs third {} (Δ {}{}) — {}",
                    fmt_val(av, unit),
                    fmt_val(bv, unit),
                    if delta >= 0.0 { "+" } else { "" },
                    fmt_val(delta, unit),
                    if status == CheckStatus::Agree { "within threshold" } else { "beyond threshold" }
                ),
            }
        }
        _ => FieldCheck {
            field,
            official: a,
            third: b,
            delta: None,
            unit,
            threshold,
            status: CheckStatus::Missing,
            note: "not reported by both sources".into(),
        },
    }
}

fn check_direction(field: &'static str, a: Option<f64>, b: Option<f64>, threshold: f64) -> FieldCheck {
    match (a, b) {
        (Some(av), Some(bv)) => {
            // Signed shortest difference third - official, in (-180, 180].
            let mut delta = (bv - av) % 360.0;
            if delta > 180.0 {
                delta -= 360.0;
            }
            if delta <= -180.0 {
                delta += 360.0;
            }
            let status = if delta.abs() <= threshold { CheckStatus::Agree } else { CheckStatus::Disagree };
            FieldCheck {
                field,
                official: Some(av),
                third: Some(bv),
                delta: Some(delta),
                unit: "°",
                threshold,
                status,
                note: format!(
                    "official {:.0}° vs third {:.0}° (Δ {:+.0}°) — {}",
                    av,
                    bv,
                    delta,
                    if status == CheckStatus::Agree { "within threshold" } else { "beyond threshold" }
                ),
            }
        }
        _ => FieldCheck {
            field,
            official: a,
            third: b,
            delta: None,
            unit: "°",
            threshold,
            status: CheckStatus::Missing,
            note: "not reported by both sources".into(),
        },
    }
}

/// Compare the radar coverage of the official mosaic and the third-party radar.
pub fn compare_radar_coverage(official_pct: f64, third_pct: f64) -> RadarCheck {
    let official_pct = if official_pct.is_finite() { official_pct.max(0.0) } else { 0.0 };
    let third_pct = if third_pct.is_finite() { third_pct.max(0.0) } else { 0.0 };
    let delta = third_pct - official_pct;
    let status = if official_pct < 1.5 && third_pct < 1.5 {
        CheckStatus::Agree
    } else if delta.abs() <= RADAR_COVERAGE_THRESHOLD_PCT.max(0.5 * official_pct.max(third_pct)) {
        CheckStatus::Agree
    } else {
        CheckStatus::Disagree
    };
    let note = if official_pct < 1.5 && third_pct < 1.5 {
        "both radars show no significant echo in view".to_string()
    } else {
        format!(
            "official {:.1}% vs third {:.1}% of view (Δ {:+.1} pp) — {}",
            official_pct,
            third_pct,
            delta,
            if status == CheckStatus::Agree { "within threshold" } else { "beyond threshold" }
        )
    };
    RadarCheck {
        official_source: SourceId::EcccRadar.info(),
        third_source: SourceId::RainViewer.info(),
        official_pct,
        third_pct,
        delta_pct: delta,
        status,
        note,
    }
}

fn confidence_from(disagree: usize, missing: usize, penalties: i32) -> (Confidence, u8) {
    let raw = 100i32 - 25 * disagree as i32 - 5 * missing as i32 - penalties;
    let score = raw.clamp(15, 100) as u8;
    let conf = if disagree == 0 && missing <= 1 && penalties <= 5 {
        Confidence::High
    } else if disagree <= 1 && penalties <= 20 {
        Confidence::Medium
    } else {
        Confidence::Low
    };
    (conf, score)
}

/// Short human duration for ages and differences, e.g. "2 h 10 min".
pub fn age_text(secs: i64) -> String {
    let secs = secs.max(0);
    let mins = secs / 60;
    if mins < 60 {
        format!("{mins} min")
    } else if mins < 60 * 24 {
        format!("{} h {:02} min", mins / 60, mins % 60)
    } else {
        format!("{} days", mins / (60 * 24))
    }
}

/// Why a disagreeing field may differ, in plain language.
pub fn explain_field(f: &FieldCheck) -> String {
    let ov = f.official.map(|v| fmt_val(v, f.unit)).unwrap_or_else(|| "n/a".into());
    let tv = f.third.map(|v| fmt_val(v, f.unit)).unwrap_or_else(|| "n/a".into());
    let why = match f.field {
        "current temp" => "the two models resolve the local air mass differently",
        "feels like" => "different wind and humidity inputs change the apparent temperature",
        "wind speed" => "station exposure and model grid resolution differ",
        "wind direction" => "small pressure-pattern differences shift the wind",
        "current precip" => "one source reports precipitation at the station and the other does not",
        "next 12h mean temp" => "the models diverge on the temperature trend",
        "next 12h rain" | "next 12h snow" => "the models disagree on precipitation amounts",
        "next 12h precip chance" => "the models disagree on precipitation timing or chance",
        "next 12h max gust" => "the models disagree on peak wind",
        "radar coverage" => "the radar mosaics use different beams, coverage and smoothing",
        _ => "the two sources differ beyond the threshold",
    };
    format!(
        "{why} (official {ov} vs third {tv}, threshold {} {})",
        f.threshold, f.unit
    )
}

/// Reference time for freshness checks: the newest observation time among the
/// sources that answered. Old observations are measured against the freshest.
pub fn reference_time(sources: &[ForecastSource]) -> i64 {
    sources.iter().map(|s| s.data.now_unix()).max().unwrap_or(0)
}

/// Compare two sources (official first). `radar_check` is appended as an extra field.
pub fn compare_forecasts(
    official: &ForecastSource,
    third: &ForecastSource,
    radar_check: Option<&RadarCheck>,
    now: i64,
) -> CrossCheck {
    let a = snapshot(&official.data);
    let b = snapshot(&third.data);
    let mut fields = vec![
        check_linear("current temp", a.temp_c, b.temp_c, TEMP_THRESHOLD_C, "°C"),
        check_linear("feels like", a.feels_c, b.feels_c, FEELS_THRESHOLD_C, "°C"),
        check_linear("wind speed", a.wind_kmh, b.wind_kmh, WIND_THRESHOLD_KMH, "km/h"),
        check_direction("wind direction", a.wind_dir_deg, b.wind_dir_deg, WIND_DIR_THRESHOLD_DEG),
        check_linear("current precip", a.precip_now_mm, b.precip_now_mm, PRECIP_NOW_THRESHOLD_MM, "mm"),
        check_linear("next 12h mean temp", a.mean_temp_12h, b.mean_temp_12h, MEAN_TEMP_12H_THRESHOLD_C, "°C"),
        check_linear("next 12h rain", a.rain_12h_mm, b.rain_12h_mm, RAIN_12H_THRESHOLD_MM, "mm"),
        check_linear("next 12h snow", a.snow_12h_cm, b.snow_12h_cm, SNOW_12H_THRESHOLD_CM, "cm"),
        check_linear("next 12h precip chance", a.prob_max_12h, b.prob_max_12h, PROB_12H_THRESHOLD_PCT, "%"),
        check_linear("next 12h max gust", a.gust_max_12h, b.gust_max_12h, GUST_12H_THRESHOLD_KMH, "km/h"),
    ];
    if let Some(rc) = radar_check {
        fields.push(rc.as_field());
    }
    let agree = fields.iter().filter(|f| f.status == CheckStatus::Agree).count();
    let disagree = fields.iter().filter(|f| f.status == CheckStatus::Disagree).count();
    let missing = fields.iter().filter(|f| f.status == CheckStatus::Missing).count();
    let disagree_names: Vec<&str> = fields.iter().filter(|f| f.status == CheckStatus::Disagree).map(|f| f.field).collect();

    // Confidence reasons: agreement, missing fields, stale caches and old observations.
    let mut reasons: Vec<String> = Vec::new();
    reasons.push(format!("{agree}/{} compared fields agree within thresholds", agree + disagree));
    if disagree > 0 {
        reasons.push(format!("{disagree} field(s) beyond threshold ({}): {}", disagree_names.join(", "), disagree * 25));
    }
    if missing > 0 {
        reasons.push(format!("{missing} field(s) not reported by both sources (-{})", missing * 5));
    }
    let mut penalties: i32 = 0;
    if official.stale {
        penalties += 10;
        reasons.push(format!("official source {} is cached/stale (-10)", official.source.name));
    }
    if third.stale {
        penalties += 10;
        reasons.push(format!("third-party source {} is cached/stale (-10)", third.source.name));
    }
    if now > 0 {
        let off_obs_age = now - official.data.now_unix();
        if off_obs_age > 2 * 3600 {
            penalties += 10;
            reasons.push(format!("official observation is {} old (-10)", age_text(off_obs_age)));
        }
        let third_obs_age = now - third.data.now_unix();
        if third_obs_age > 2 * 3600 {
            penalties += 10;
            reasons.push(format!("third-party observation is {} old (-10)", age_text(third_obs_age)));
        }
        for (label, src) in [("official", &official.data), ("third-party", &third.data)] {
            if src.fetched_at > 0 && now - src.fetched_at > 3600 {
                penalties += 5;
                reasons.push(format!("{label} data was fetched {} ago (-5)", age_text(now - src.fetched_at)));
            }
        }
    }
    let obs_gap_min = (third.data.current.time - official.data.current.time).num_minutes().abs();
    if obs_gap_min > 90 {
        penalties += 5;
        reasons.push(format!("observation times differ by {} (official {} vs third {})", age_text(obs_gap_min * 60), official.data.current.time.format("%H:%M"), third.data.current.time.format("%H:%M")));
    }
    let (confidence, score) = confidence_from(disagree, missing, penalties);

    // Trust policy: official tier wins unless it is stale and the third party is fresh.
    let (preferred, reason) = if official.stale && !third.stale {
        (
            Some(third.source),
            "official source is cached/stale while the third-party source is fresh, so third-party is used as primary".to_string(),
        )
    } else {
        let mut why = format!(
            "official tier kept as primary by policy ({} vs {})",
            official.source.name, third.source.name
        );
        if disagree == 0 {
            why.push_str("; sources agree within thresholds");
        } else {
            why.push_str(&format!("; {disagree} field(s) disagree and are flagged for caution"));
        }
        if official.stale {
            why.push_str("; both sources are cached");
        }
        (Some(official.source), why)
    };

    let summary = if disagree == 0 {
        format!(
            "{} vs {}: {}/{} comparable fields agree, confidence {}.",
            official.source.name,
            third.source.name,
            agree,
            agree + disagree,
            confidence.label()
        )
    } else {
        format!(
            "{} vs {}: {agree}/{} comparable fields agree; DISAGREE on {}; confidence {}.",
            official.source.name,
            third.source.name,
            agree + disagree,
            disagree_names.join(", "),
            confidence.label()
        )
    };

    CrossCheck {
        official_source: Some(official.source),
        third_source: Some(third.source),
        fields,
        agree,
        disagree,
        missing,
        confidence,
        score,
        preferred,
        reason,
        reasons,
        summary,
        single_source: false,
        computed_at: now,
    }
}

/// Build the cross-check from the sources that answered. Handles the single
/// source case honestly (no comparison possible, lower confidence).
pub fn build_crosscheck(sources: &[ForecastSource], radar_check: Option<&RadarCheck>, now: i64) -> CrossCheck {
    let official = sources.iter().find(|s| s.source.tier == Tier::Official);
    let third = sources.iter().find(|s| s.source.tier == Tier::ThirdParty);
    if let (Some(o), Some(t)) = (official, third) {
        return compare_forecasts(o, t, radar_check, now);
    }
    // Single source.
    let single = sources.first();
    let mut fields: Vec<FieldCheck> = Vec::new();
    if let Some(rc) = radar_check {
        fields.push(rc.as_field());
    }
    match single {
        Some(s) if s.source.tier == Tier::Official => {
            let disagree = fields.iter().filter(|f| f.status == CheckStatus::Disagree).count();
            let (confidence, score) = if disagree > 0 {
                (Confidence::Medium, 65)
            } else {
                (Confidence::Medium, 75)
            };
            CrossCheck {
                official_source: Some(s.source),
                third_source: None,
                fields,
                agree: 0,
                disagree,
                missing: 0,
                confidence,
                score,
                preferred: Some(s.source),
                reason: "only the official source answered; the third-party cross-check is unavailable".into(),
                reasons: {
                    let mut r = vec!["only the official source answered; no third-party comparison possible".to_string()];
                    if disagree > 0 {
                        r.push(format!("{disagree} radar coverage field(s) disagree"));
                    }
                    r
                },
                summary: format!("Single source: {} [OFFICIAL]. No third-party data to cross-check.", s.source.name),
                single_source: true,
                computed_at: now,
            }
        }
        Some(s) => {
            let disagree = fields.iter().filter(|f| f.status == CheckStatus::Disagree).count();
            CrossCheck {
                official_source: None,
                third_source: Some(s.source),
                fields,
                agree: 0,
                disagree,
                missing: 0,
                confidence: Confidence::Low,
                score: 40,
                preferred: Some(s.source),
                reason: "official source unavailable; third-party is the only source".into(),
                reasons: vec!["official source unavailable; only the third-party source answered".into()],
                summary: format!("Single source: {} [THIRD-PARTY] only (official unavailable). Unverified.", s.source.name),
                single_source: true,
                computed_at: now,
            }
        }
        None => CrossCheck {
            official_source: None,
            third_source: None,
            fields,
            agree: 0,
            disagree: 0,
            missing: 0,
            confidence: Confidence::Low,
            score: 0,
            preferred: None,
            reason: "no source answered".into(),
            reasons: vec!["no source answered".into()],
            summary: "No source available.".into(),
            single_source: true,
            computed_at: now,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast, WeatherData};
    use crate::sources::SourceId;

    /// Third-party fixture: Winnipeg from Open-Meteo.
    fn open_meteo() -> WeatherData {
        let raw: RawForecast = serde_json::from_str(include_str!("../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 12_345).unwrap()
    }

    /// Official-like copy of the Open-Meteo fixture (ECCC current is -11.1 C at 05:00 local).
    fn official_from_third(third: &WeatherData, temp_delta: f64, wind_delta: f64) -> WeatherData {
        let mut w = third.clone();
        w.current.temp_c += temp_delta;
        w.current.feels_c += temp_delta;
        w.current.wind_kmh += wind_delta;
        w
    }

    /// Official-like copy of the third-party fixture, nudged within thresholds
    /// (temp -0.6 C, feels -0.8 C, wind +2.9 km/h, direction +6 deg).
    fn agreeing_official(third: &WeatherData) -> WeatherData {
        let mut w = third.clone();
        w.current.temp_c -= 0.6;
        w.current.feels_c -= 0.8;
        w.current.wind_kmh += 2.9;
        w.current.wind_dir_deg += 6.0;
        w
    }

    fn src(id: SourceId, data: WeatherData, stale: bool) -> ForecastSource {
        ForecastSource { source: id.info(), data, stale }
    }

    fn winnipeg_eccc_like() -> WeatherData {
        let mut w = open_meteo();
        w.current.temp_c = -11.1;
        w.current.feels_c = -22.0;
        w.current.wind_kmh = 39.0;
        w.current.wind_dir_deg = 328.0;
        w
    }

    #[test]
    fn agreeing_sources_give_high_confidence() {
        let third = open_meteo(); // -12.3 C, feels -18.7, wind 19.1, dir 324
        let official = agreeing_official(&third); // -12.9 C, feels -19.5, wind 22.0, dir 330
        let o = src(SourceId::EcccCitypage, official, false);
        let p = src(SourceId::OpenMeteo, third, false);
        let cc = compare_forecasts(&o, &p, None, 100);
        assert!(!cc.single_source);
        assert_eq!(cc.disagree, 0, "unexpected disagreements: {:?}", cc.disagreements());
        assert_eq!(cc.agree, 10);
        assert_eq!(cc.confidence, Confidence::High);
        assert!(cc.score >= 80, "score {}", cc.score);
        assert!(cc.preferred_is_official());
        assert!(cc.summary.contains("10/10"), "{}", cc.summary);
        assert!(cc.reason.contains("official tier kept"));
        // The figures on each field are real computed deltas.
        let temp = &cc.fields[0];
        assert_eq!(temp.field, "current temp");
        assert!((temp.official.unwrap() - (-12.9)).abs() < 1e-9);
        assert!((temp.third.unwrap() - (-12.3)).abs() < 1e-9);
        assert!((temp.delta.unwrap() - 0.6).abs() < 1e-9);
        assert_eq!(temp.status, CheckStatus::Agree);
        // Wind direction: 330 vs 324 = -6 deg, within 45.
        let dir = &cc.fields[3];
        assert_eq!(dir.status, CheckStatus::Agree);
        assert!((dir.delta.unwrap() + 6.0).abs() < 1e-6);
    }

    #[test]
    fn disagreeing_sources_are_flagged_and_lower_confidence() {
        let third = open_meteo();
        // Official runs 4.5 C warmer, 22 km/h windier, 50 deg different wind, 4 mm wetter now.
        let mut official = official_from_third(&third, 0.0, 0.0);
        official.current.temp_c = third.current.temp_c + 4.5;
        official.current.feels_c = third.current.feels_c;
        official.current.wind_kmh = third.current.wind_kmh + 22.0;
        official.current.wind_dir_deg = third.current.wind_dir_deg + 50.0;
        official.current.precip_mm = third.current.precip_mm + 4.0;
        let o = src(SourceId::Nws, official, false);
        let p = src(SourceId::OpenMeteo, third, false);
        let cc = compare_forecasts(&o, &p, None, 100);
        assert_eq!(cc.disagree, 4, "{:?}", cc.disagreements().iter().map(|f| f.field).collect::<Vec<_>>());
        let names: Vec<&str> = cc.disagreements().iter().map(|f| f.field).collect();
        assert_eq!(names, vec!["current temp", "wind speed", "wind direction", "current precip"]);
        assert_eq!(cc.confidence, Confidence::Low);
        assert!(cc.score < 50, "score {}", cc.score);
        // Official still preferred (fresh), but flagged.
        assert!(cc.preferred_is_official());
        assert!(cc.summary.contains("DISAGREE"), "{}", cc.summary);
        assert!(cc.reason.contains("flagged"), "{}", cc.reason);
        let temp = &cc.fields[0];
        assert_eq!(temp.status, CheckStatus::Disagree);
        // Delta is third minus official: -4.5 C.
        assert!((temp.delta.unwrap() + 4.5).abs() < 1e-9, "{:?}", temp.delta);
        assert!(temp.note.contains("beyond threshold"), "{}", temp.note);
    }

    #[test]
    fn real_eccc_winnipeg_disagrees_with_open_meteo_on_wind_and_feels_like() {
        // Real fixture values: ECCC citypage says -11.1 C, feels -22, wind 39 km/h;
        // Open-Meteo says -12.3 C, feels -18.7, wind 19.1 km/h. The cross-check
        // must flag exactly those two fields and lower confidence.
        let third = open_meteo();
        let official = winnipeg_eccc_like();
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, official, false), &src(SourceId::OpenMeteo, third, false), None, 0);
        let names: Vec<&str> = cc.disagreements().iter().map(|f| f.field).collect();
        assert_eq!(names, vec!["feels like", "wind speed"], "{:?}", cc.fields);
        assert_eq!(cc.disagree, 2);
        assert_eq!(cc.confidence, Confidence::Low);
        assert!(cc.preferred_is_official());
        let temp = &cc.fields[0];
        assert_eq!(temp.status, CheckStatus::Agree, "temp delta -1.2 is within 2 C");
    }

    #[test]
    fn one_or_two_disagreements_is_medium_confidence() {
        let third = open_meteo();
        let mut official = official_from_third(&third, 5.0, 0.0); // temp and feels off
        official.current.feels_c = third.current.feels_c; // only temp off
        let o = src(SourceId::EcccCitypage, official, false);
        let p = src(SourceId::OpenMeteo, third, false);
        let cc = compare_forecasts(&o, &p, None, 0);
        assert_eq!(cc.disagree, 1, "{:?}", cc.disagreements().iter().map(|f| f.field).collect::<Vec<_>>());
        assert_eq!(cc.confidence, Confidence::Medium);
    }

    #[test]
    fn stale_official_loses_to_fresh_third_party() {
        let third = open_meteo();
        let official = winnipeg_eccc_like();
        let o = src(SourceId::EcccCitypage, official, true);
        let p = src(SourceId::OpenMeteo, third, false);
        let cc = compare_forecasts(&o, &p, None, 0);
        assert!(!cc.preferred_is_official());
        assert_eq!(cc.preferred.unwrap().id, SourceId::OpenMeteo);
        assert!(cc.reason.contains("stale"), "{}", cc.reason);
    }

    #[test]
    fn missing_fields_are_not_counted_as_disagreements() {
        let third = open_meteo();
        let mut official = agreeing_official(&third);
        // Official without gusts and precipitation chance: two fields go N/A.
        for h in official.hourly.iter_mut() {
            h.gust_kmh = None;
            h.precip_prob = None;
        }
        official.daily.clear();
        let o = src(SourceId::EcccCitypage, official, false);
        let p = src(SourceId::OpenMeteo, third, false);
        let cc = compare_forecasts(&o, &p, None, 0);
        assert_eq!(cc.disagree, 0);
        assert_eq!(cc.missing, 2);
        assert_eq!(cc.confidence, Confidence::Medium); // one missing too many for high
        let gust = cc.fields.iter().find(|f| f.field == "next 12h max gust").unwrap();
        assert_eq!(gust.status, CheckStatus::Missing);
        assert!(cc.summary.contains("8/8"), "{}", cc.summary);
    }

    #[test]
    fn radar_coverage_comparison() {
        let agree = compare_radar_coverage(12.0, 15.0);
        assert_eq!(agree.status, CheckStatus::Agree);
        let both_clear = compare_radar_coverage(0.0, 0.4);
        assert_eq!(both_clear.status, CheckStatus::Agree);
        assert!(both_clear.note.contains("no significant echo"));
        let disagree = compare_radar_coverage(2.0, 30.0);
        assert_eq!(disagree.status, CheckStatus::Disagree);
        assert!(disagree.note.contains("beyond threshold"), "{}", disagree.note);
        assert!((disagree.delta_pct - 28.0).abs() < 1e-9);
        // Appended to the cross-check as a field.
        let third = open_meteo();
        let official = agreeing_official(&third);
        let rc = compare_radar_coverage(2.0, 30.0);
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, official, false), &src(SourceId::OpenMeteo, third, false), Some(&rc), 0);
        let radar = cc.fields.last().unwrap();
        assert_eq!(radar.field, "radar coverage");
        assert_eq!(radar.status, CheckStatus::Disagree);
        assert_eq!(cc.fields.len(), 11);
        assert_eq!(cc.disagree, 1);
    }

    #[test]
    fn single_source_cases_are_honest() {
        let third = open_meteo();
        let only_third = vec![src(SourceId::OpenMeteo, third.clone(), false)];
        let cc = build_crosscheck(&only_third, None, 5);
        assert!(cc.single_source);
        assert_eq!(cc.confidence, Confidence::Low);
        assert!(!cc.preferred_is_official());
        assert!(cc.summary.contains("Unverified"), "{}", cc.summary);

        let only_official = vec![src(SourceId::EcccCitypage, third, false)];
        let cc = build_crosscheck(&only_official, None, 5);
        assert!(cc.single_source);
        assert_eq!(cc.confidence, Confidence::Medium);
        assert!(cc.preferred_is_official());
        assert!(cc.summary.contains("Single source"), "{}", cc.summary);

        let none: Vec<ForecastSource> = Vec::new();
        let cc = build_crosscheck(&none, None, 5);
        assert_eq!(cc.score, 0);
        assert!(cc.preferred.is_none());
    }

    #[test]
    fn build_crosscheck_picks_tiers_from_mixed_list() {
        let third = open_meteo();
        let official = agreeing_official(&third);
        // Third-party listed first on purpose: the builder must find tiers, not order.
        let sources = vec![src(SourceId::OpenMeteo, third, false), src(SourceId::Nws, official, false)];
        let cc = build_crosscheck(&sources, None, 9);
        assert!(!cc.single_source);
        assert_eq!(cc.official_source.unwrap().id, SourceId::Nws);
        assert_eq!(cc.third_source.unwrap().id, SourceId::OpenMeteo);
        assert_eq!(cc.disagree, 0);
        assert_eq!(cc.confidence, Confidence::High);
    }

    #[test]
    fn next_12h_fields_compare_real_forecast_slices() {
        let third = open_meteo();
        // Official: 3 C colder for the next 12 hours, 6 cm more snow, 4.8 mm more rain.
        let mut official = agreeing_official(&third);
        let start = official.now_idx;
        for h in official.hourly[start..start + 12].iter_mut() {
            h.temp_c -= 3.0;
            h.snow_cm += 0.5; // 6 cm over 12 hours
            h.rain_mm += 0.4; // 4.8 mm over 12 hours
        }
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, official, false), &src(SourceId::OpenMeteo, third, false), None, 0);
        let snow = cc.fields.iter().find(|f| f.field == "next 12h snow").unwrap();
        assert_eq!(snow.status, CheckStatus::Disagree);
        assert!((snow.delta.unwrap() + 6.0).abs() < 1e-6, "{:?}", snow.delta);
        let rain = cc.fields.iter().find(|f| f.field == "next 12h rain").unwrap();
        assert_eq!(rain.status, CheckStatus::Disagree);
        assert!((rain.delta.unwrap() + 4.8).abs() < 1e-6);
    }

    #[test]
    fn confidence_reasons_name_the_causes() {
        let third = open_meteo();
        let official = agreeing_official(&third);
        let ok = compare_forecasts(&src(SourceId::EcccCitypage, official.clone(), false), &src(SourceId::OpenMeteo, third.clone(), false), None, 0);
        assert_eq!(ok.confidence, Confidence::High);
        assert!(ok.reasons.iter().any(|r| r.contains("10/10 compared fields agree")), "{:?}", ok.reasons);

        // Disagreement reasons and plain-language explanations.
        let mut off = official.clone();
        off.current.wind_kmh = third.current.wind_kmh + 22.0;
        off.current.feels_c = third.current.feels_c + 5.0;
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, off, false), &src(SourceId::OpenMeteo, third, false), None, 0);
        assert_eq!(cc.disagree, 2);
        assert!(cc.reasons.iter().any(|r| r.contains("beyond threshold") && r.contains("wind speed")), "{:?}", cc.reasons);
        let wind = cc.fields.iter().find(|f| f.field == "wind speed").unwrap();
        let ex = explain_field(wind);
        assert!(ex.contains("station exposure"), "{ex}");
        assert!(ex.contains("wind speed") == false);
        assert!(ex.contains("official") && ex.contains("third"), "{ex}");
    }

    #[test]
    fn stale_and_old_data_lower_confidence_with_reasons() {
        let third = open_meteo();
        let official = agreeing_official(&third);
        // Agreeing fields, but the official cache is stale -> no longer HIGH.
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, official.clone(), true), &src(SourceId::OpenMeteo, third.clone(), false), None, 0);
        assert_eq!(cc.disagree, 0);
        assert_ne!(cc.confidence, Confidence::High);
        assert!(cc.score < 100);
        assert!(cc.reasons.iter().any(|r| r.contains("official source") && r.contains("stale")), "{:?}", cc.reasons);

        // Out-of-date observations: official observed 3 hours before `now`.
        let mut fresh_third = third.clone();
        fresh_third.fetched_at = third.now_unix() + 3 * 3600;
        let now = fresh_third.fetched_at;
        let mut old_official = official.clone();
        old_official.current.time -= chrono::Duration::hours(3);
        old_official.fetched_at = now - 7200; // fetched 2 h ago
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, old_official, false), &src(SourceId::OpenMeteo, fresh_third, false), None, now);
        assert!(cc.reasons.iter().any(|r| r.contains("observation is") && r.contains("old")), "{:?}", cc.reasons);
        assert!(cc.reasons.iter().any(|r| r.contains("fetched")), "{:?}", cc.reasons);
        assert_ne!(cc.confidence, Confidence::High);

        // Observation times that differ between the sources are flagged.
        let mut lagging = official;
        lagging.current.time -= chrono::Duration::hours(2);
        lagging.fetched_at = 0;
        let cc = compare_forecasts(&src(SourceId::EcccCitypage, lagging, false), &src(SourceId::OpenMeteo, third, false), None, 0);
        assert!(cc.reasons.iter().any(|r| r.contains("observation times differ")), "{:?}", cc.reasons);
    }
}
