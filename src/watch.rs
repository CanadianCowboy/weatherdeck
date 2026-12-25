//! Personal watch rules: frost, wind, rain/snow starting and temperature drop.
//! Rules live in the config file. When one fires, the app shows it in the
//! banner, writes a line to the notify log and rings the terminal bell.

use serde::{Deserialize, Serialize};

use crate::api::open_meteo::WeatherData;
use crate::units::Units;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WatchKind {
    Frost,
    Wind,
    RainSnow,
    TempDrop,
}

impl WatchKind {
    pub const ALL: [WatchKind; 4] = [WatchKind::Frost, WatchKind::Wind, WatchKind::RainSnow, WatchKind::TempDrop];

    pub fn label(self) -> &'static str {
        match self {
            WatchKind::Frost => "FROST",
            WatchKind::Wind => "WIND",
            WatchKind::RainSnow => "RAIN/SNOW START",
            WatchKind::TempDrop => "TEMP DROP",
        }
    }

    /// Short explanation of what the threshold means.
    pub fn meaning(self) -> &'static str {
        match self {
            WatchKind::Frost => "alert when temperature drops to or below this (°C)",
            WatchKind::Wind => "alert when wind or gust reaches this (km/h)",
            WatchKind::RainSnow => "alert when rain or snow starts within this many hours",
            WatchKind::TempDrop => "alert when temperature falls this much (°C) in the next 12 h",
        }
    }

    /// Unit shown next to the threshold in the editor.
    pub fn unit(self) -> &'static str {
        match self {
            WatchKind::Frost | WatchKind::TempDrop => "°C",
            WatchKind::Wind => "km/h",
            WatchKind::RainSnow => "h",
        }
    }

    /// Step used by the +/- keys.
    pub fn step(self) -> f64 {
        match self {
            WatchKind::Frost | WatchKind::TempDrop => 1.0,
            WatchKind::Wind => 5.0,
            WatchKind::RainSnow => 1.0,
        }
    }

    pub fn default_threshold(self) -> f64 {
        match self {
            WatchKind::Frost => 0.0,
            WatchKind::Wind => 50.0,
            WatchKind::RainSnow => 3.0,
            WatchKind::TempDrop => 8.0,
        }
    }

    pub fn next(self) -> WatchKind {
        let i = WatchKind::ALL.iter().position(|k| *k == self).unwrap_or(0);
        WatchKind::ALL[(i + 1) % WatchKind::ALL.len()]
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchRule {
    pub kind: WatchKind,
    pub threshold: f64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl WatchRule {
    pub fn new(kind: WatchKind) -> Self {
        WatchRule { kind, threshold: kind.default_threshold(), enabled: true }
    }

    pub fn id(&self) -> String {
        format!("{:?}:{:.1}", self.kind, self.threshold)
    }

    pub fn threshold_text(&self) -> String {
        match self.kind {
            WatchKind::Wind => format!("{:.0} {}", self.threshold, self.kind.unit()),
            WatchKind::Frost | WatchKind::TempDrop => format!("{:.1} {}", self.threshold, self.kind.unit()),
            WatchKind::RainSnow => format!("{:.0} {}", self.threshold.max(1.0).round(), self.kind.unit()),
        }
    }
}

/// Default rules offered on a fresh config.
pub fn default_rules() -> Vec<WatchRule> {
    WatchKind::ALL.into_iter().map(WatchRule::new).collect()
}

/// One active watch hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    pub kind: WatchKind,
    pub rule_id: String,
    pub title: String,
    pub detail: String,
}

impl Trigger {
    pub fn line(&self) -> String {
        format!("{} — {}", self.title, self.detail)
    }
}

/// Evaluate all enabled rules against the weather payload.
pub fn evaluate(rules: &[WatchRule], w: &WeatherData, u: &Units) -> Vec<Trigger> {
    let mut out = Vec::new();
    let next12 = w.next_hours(12);
    for rule in rules.iter().filter(|r| r.enabled) {
        match rule.kind {
            WatchKind::Frost => {
                let mut coldest: Option<(f64, chrono::NaiveDateTime)> = None;
                let mut consider = |t: f64, at: chrono::NaiveDateTime| {
                    if t.is_finite() && coldest.map(|(c, _)| t < c).unwrap_or(true) {
                        coldest = Some((t, at));
                    }
                };
                consider(w.current.temp_c, w.current.time);
                for h in next12 {
                    consider(h.temp_c, h.time);
                }
                if let Some((t, at)) = coldest {
                    if t <= rule.threshold {
                        out.push(Trigger {
                            kind: rule.kind,
                            rule_id: rule.id(),
                            title: "FROST WATCH".into(),
                            detail: format!(
                                "Low {} at {} (rule {})",
                                u.fmt_temp(t),
                                at.format("%H:%M"),
                                rule.threshold_text()
                            ),
                        });
                    }
                }
            }
            WatchKind::Wind => {
                let mut worst = w.current.wind_kmh;
                let mut when = w.current.time;
                if let Some(g) = w.current.gust_kmh {
                    if g > worst {
                        worst = g;
                        when = w.current.time;
                    }
                }
                for h in next12 {
                    for v in [h.wind_kmh, h.gust_kmh.unwrap_or(0.0)] {
                        if v > worst {
                            worst = v;
                            when = h.time;
                        }
                    }
                }
                if worst >= rule.threshold {
                    out.push(Trigger {
                        kind: rule.kind,
                        rule_id: rule.id(),
                        title: "WIND WATCH".into(),
                        detail: format!(
                            "Up to {} at {} (rule {})",
                            u.fmt_wind(worst),
                            when.format("%H:%M"),
                            rule.threshold_text()
                        ),
                    });
                }
            }
            WatchKind::RainSnow => {
                let hours = (rule.threshold.max(1.0).round() as usize).min(24);
                let already = w.current.rain_mm + w.current.snow_cm >= 0.1;
                if !already {
                    for h in w.next_hours(hours) {
                        let detail = if h.snow_cm >= 0.05 {
                            Some(format!("Snow starts around {} ({})", h.time.format("%H:%M"), u.fmt_snow(h.snow_cm)))
                        } else if h.rain_mm >= 0.1 {
                            Some(format!("Rain starts around {} ({})", h.time.format("%H:%M"), u.fmt_precip(h.rain_mm)))
                        } else if h.precip_prob.unwrap_or(0.0) >= 50.0 {
                            Some(format!(
                                "Precipitation possible around {} (P{:.0}%)",
                                h.time.format("%H:%M"),
                                h.precip_prob.unwrap_or(0.0)
                            ))
                        } else {
                            None
                        };
                        if let Some(detail) = detail {
                            out.push(Trigger {
                                kind: rule.kind,
                                rule_id: rule.id(),
                                title: "RAIN/SNOW START".into(),
                                detail: format!("{detail} (within {hours} h)"),
                            });
                            break;
                        }
                    }
                }
            }
            WatchKind::TempDrop => {
                let mut pts: Vec<(f64, chrono::NaiveDateTime)> = vec![(w.current.temp_c, w.current.time)];
                for h in next12 {
                    pts.push((h.temp_c, h.time));
                }
                let mut best: Option<(f64, f64, f64, chrono::NaiveDateTime)> = None;
                let mut peak: Option<(f64, usize)> = None;
                for (i, (t, _)) in pts.iter().enumerate() {
                    if !t.is_finite() {
                        continue;
                    }
                    if peak.map(|(p, _)| *t > p).unwrap_or(true) {
                        peak = Some((*t, i));
                    }
                    if let Some((p, _)) = peak {
                        let drop = p - *t;
                        if best.map(|(d, _, _, _)| drop > d).unwrap_or(true) {
                            best = Some((drop, p, *t, pts[i].1));
                        }
                    }
                }
                if let Some((drop, hi, lo, at)) = best {
                    if drop >= rule.threshold {
                        out.push(Trigger {
                            kind: rule.kind,
                            rule_id: rule.id(),
                            title: "TEMP DROP".into(),
                            detail: format!(
                                "Falls {} from {} to {} by {} (rule {})",
                                u.fmt_temp_short(drop),
                                u.fmt_temp_short(hi),
                                u.fmt_temp_short(lo),
                                at.format("%H:%M"),
                                rule.threshold_text()
                            ),
                        });
                    }
                }
            }
        }
    }
    out
}

/// One line for the notify log file.
pub fn log_line(trigger: &Trigger, place: &str, local_time: &str) -> String {
    format!("[{local_time}] {place} | {} | {}", trigger.title, trigger.detail)
}

/// Where the notify log lives (next to the cache files).
pub fn log_path() -> std::path::PathBuf {
    crate::cache::Cache::default_dir().join("notify.log")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::open_meteo::{parse_forecast, RawForecast};
    use crate::config::{SavedLocation, UnitsSetting};

    fn weather() -> WeatherData {
        let raw: RawForecast =
            serde_json::from_str(include_str!("../tests/fixtures/open_meteo_forecast.json")).unwrap();
        parse_forecast(&raw, 12_345).unwrap()
    }

    fn units() -> Units {
        Units::for_location(UnitsSetting::Metric, &SavedLocation::winnipeg())
    }

    fn rule(kind: WatchKind, threshold: f64) -> WatchRule {
        WatchRule { kind, threshold, enabled: true }
    }

    #[test]
    fn default_rules_cover_all_kinds_and_are_enabled() {
        let rules = default_rules();
        assert_eq!(rules.len(), 4);
        for k in WatchKind::ALL {
            assert!(rules.iter().any(|r| r.kind == k));
            assert!(!k.meaning().is_empty());
            assert!(!k.unit().is_empty());
            let next = k.next();
            assert_eq!(next.next().next().next(), k);
        }
        assert_eq!(WatchKind::Frost.next(), WatchKind::Wind);
    }

    #[test]
    fn frost_rule_fires_at_or_below_threshold() {
        let w = weather(); // current -12.3 C, next hours colder
        let hit = evaluate(&[rule(WatchKind::Frost, 0.0)], &w, &units());
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].kind, WatchKind::Frost);
        assert!(hit[0].detail.contains("Low"), "{}", hit[0].detail);
        // Very low limit does not fire.
        let none = evaluate(&[rule(WatchKind::Frost, -80.0)], &w, &units());
        assert!(none.is_empty());
        // Disabled rule never fires.
        let off = WatchRule { kind: WatchKind::Frost, threshold: 10.0, enabled: false };
        assert!(evaluate(&[off], &w, &units()).is_empty());
    }

    #[test]
    fn wind_rule_fires_above_threshold() {
        let w = weather(); // gust 45 km/h, hourly gusts higher
        let hit = evaluate(&[rule(WatchKind::Wind, 10.0)], &w, &units());
        assert_eq!(hit.len(), 1);
        assert!(hit[0].detail.contains("Up to"), "{}", hit[0].detail);
        let none = evaluate(&[rule(WatchKind::Wind, 500.0)], &w, &units());
        assert!(none.is_empty());
    }

    #[test]
    fn rain_snow_rule_reports_first_precipitating_hour() {
        let mut w = weather();
        // Make sure the next three hours are dry, then snow starts.
        w.current.precip_mm = 0.0;
        w.current.rain_mm = 0.0;
        w.current.snow_cm = 0.0;
        let start = w.now_idx;
        for h in &mut w.hourly[start..start + 3] {
            h.rain_mm = 0.0;
            h.snow_cm = 0.0;
            h.precip_prob = Some(5.0);
        }
        assert!(evaluate(&[rule(WatchKind::RainSnow, 3.0)], &w, &units()).is_empty());
        w.hourly[start + 1].snow_cm = 0.6;
        let hit = evaluate(&[rule(WatchKind::RainSnow, 3.0)], &w, &units());
        assert_eq!(hit.len(), 1);
        assert!(hit[0].detail.contains("Snow starts"), "{}", hit[0].detail);
        // Rain case.
        w.hourly[start + 1].snow_cm = 0.0;
        w.hourly[start + 1].rain_mm = 1.2;
        let hit = evaluate(&[rule(WatchKind::RainSnow, 3.0)], &w, &units());
        assert!(hit[0].detail.contains("Rain starts"), "{}", hit[0].detail);
    }

    #[test]
    fn temp_drop_rule_fires_on_falling_temps() {
        let mut w = weather();
        let start = w.now_idx;
        w.current.temp_c = 5.0;
        for (i, h) in w.hourly[start..start + 12].iter_mut().enumerate() {
            h.temp_c = 5.0 - i as f64 * 2.0;
        }
        let hit = evaluate(&[rule(WatchKind::TempDrop, 8.0)], &w, &units());
        assert_eq!(hit.len(), 1);
        assert!(hit[0].detail.contains("Falls"), "{}", hit[0].detail);
        assert!(evaluate(&[rule(WatchKind::TempDrop, 90.0)], &w, &units()).is_empty());
    }

    #[test]
    fn trigger_becomes_a_log_line() {
        let t = Trigger {
            kind: WatchKind::Frost,
            rule_id: "Frost:0.0".into(),
            title: "FROST WATCH".into(),
            detail: "Low -13°C at 06:00 (rule 0.0 °C)".into(),
        };
        let line = log_line(&t, "Winnipeg", "2026-12-24 08:00");
        assert_eq!(line, "[2026-12-24 08:00] Winnipeg | FROST WATCH | Low -13°C at 06:00 (rule 0.0 °C)");
    }
}
