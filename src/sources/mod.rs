//! Layered source chain: official first, third-party as cross-check and fallback.
//!
//! Official tier:
//!   * ECCC GeoMet city page (`citypageweather-realtime`): conditions + forecast (Canada)
//!   * NWS (`api.weather.gov`): gridpoint forecast + hourly forecast + station observation (US)
//!   * ECCC GeoMet WMS radar mosaic (`RADAR_1KM_RRAI` + `RADAR_1KM_RSNO`)
//! Third-party tier:
//!   * Open-Meteo forecast (fallback + cross-check everywhere)
//!   * RainViewer radar (fallback + radar cross-check)
//!
//! Alerts live in `api::alerts` (NWS and ECCC GeoMet, both official).

pub mod eccc;
pub mod nws;
pub mod radar_eccc;

use std::str::FromStr;

use chrono::{DateTime, NaiveDateTime, Utc};
use chrono_tz::Tz;

use crate::api::open_meteo::{self, WeatherData};
use crate::cache::{cached_fetch, Cache};
use crate::config::SavedLocation;

pub const FORECAST_TTL: i64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Official,
    ThirdParty,
}

impl Tier {
    pub fn label(self) -> &'static str {
        match self {
            Tier::Official => "OFFICIAL",
            Tier::ThirdParty => "THIRD-PARTY",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Tier::Official => "OFF",
            Tier::ThirdParty => "3P",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceId {
    EcccCitypage,
    Nws,
    OpenMeteo,
    EcccAlerts,
    NwsAlerts,
    EcccRadar,
    RainViewer,
}

impl SourceId {
    pub fn info(self) -> SourceInfo {
        let (name, short, tier) = match self {
            SourceId::EcccCitypage => ("ECCC citypage (GeoMet)", "ECCC", Tier::Official),
            SourceId::Nws => ("NWS (api.weather.gov)", "NWS", Tier::Official),
            SourceId::OpenMeteo => ("Open-Meteo", "OPENMETEO", Tier::ThirdParty),
            SourceId::EcccAlerts => ("ECCC alerts (GeoMet)", "ECCC", Tier::Official),
            SourceId::NwsAlerts => ("NWS alerts (api.weather.gov)", "NWS", Tier::Official),
            SourceId::EcccRadar => ("ECCC GeoMet radar composite", "GEOMET", Tier::Official),
            SourceId::RainViewer => ("RainViewer", "RAINVIEWER", Tier::ThirdParty),
        };
        SourceInfo { id: self, name, short, tier }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceInfo {
    pub id: SourceId,
    pub name: &'static str,
    pub short: &'static str,
    pub tier: Tier,
}

impl SourceInfo {
    /// Short badge for panel titles, e.g. "ECCC·OFF" or "OPENMETEO·3P".
    pub fn tag(&self) -> String {
        format!("{}·{}", self.short, self.tier.short())
    }

    /// Full label, e.g. "ECCC citypage (GeoMet) [OFFICIAL]".
    pub fn label(&self) -> String {
        format!("{} [{}]", self.name, self.tier.label())
    }
}

/// Weather data from one source, with provenance.
#[derive(Debug, Clone)]
pub struct ForecastSource {
    pub source: SourceInfo,
    pub data: WeatherData,
    pub stale: bool,
}

#[derive(Debug, Default)]
pub struct ChainResult {
    /// All sources that answered, official first.
    pub sources: Vec<ForecastSource>,
    /// (source, error) for sources that failed.
    pub errors: Vec<(SourceInfo, String)>,
}

impl ChainResult {
    pub fn primary(&self) -> Option<&ForecastSource> {
        self.sources.first()
    }

    pub fn official(&self) -> Option<&ForecastSource> {
        self.sources.iter().find(|s| s.source.tier == Tier::Official)
    }

    pub fn third_party(&self) -> Option<&ForecastSource> {
        self.sources.iter().find(|s| s.source.tier == Tier::ThirdParty)
    }

    pub fn error_for(&self, id: SourceId) -> Option<&str> {
        self.errors.iter().find(|(s, _)| s.id == id).map(|(_, e)| e.as_str())
    }
}

// ---------- Time helpers ----------

pub fn parse_tz(name: &str) -> Option<Tz> {
    Tz::from_str(name.trim()).ok()
}

/// UTC offset in seconds at a given UTC instant.
pub fn tz_offset_seconds(tz: Option<Tz>, utc: DateTime<Utc>) -> i64 {
    use chrono::{Offset, TimeZone};
    match tz {
        Some(tz) => tz.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc() as i64,
        None => 0,
    }
}

pub fn utc_to_local(utc: DateTime<Utc>, tz: Option<Tz>) -> NaiveDateTime {
    match tz {
        Some(tz) => utc.with_timezone(&tz).naive_local(),
        None => utc.naive_utc(),
    }
}

pub fn parse_rfc3339_utc(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s.trim()).ok().map(|d| d.with_timezone(&Utc))
}

pub fn parse_datetime_utc(s: &str) -> Option<DateTime<Utc>> {
    parse_rfc3339_utc(s).or_else(|| {
        NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M:%S")
            .or_else(|_| NaiveDateTime::parse_from_str(s.trim(), "%Y-%m-%dT%H:%M"))
            .ok()
            .map(|n| n.and_utc())
    })
}

/// Great-circle distance in km.
pub fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6371.0088_f64;
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let dp = (lat2 - lat1).to_radians();
    let dl = (lon2 - lon1).to_radians();
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().asin()
}

/// Compass point ("NW") to degrees. Unknown returns None.
pub fn compass_to_deg(s: &str) -> Option<f64> {
    const NAMES: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW", "NW", "NNW",
    ];
    let up = s.trim().to_uppercase();
    NAMES.iter().position(|n| *n == up).map(|i| i as f64 * 22.5)
}

/// Rough country guess from coordinates, used for point forecasts (pinned
/// radar points) where we have no geocoded country code. Conservative: only
/// returns US or CA when clearly inside; overlaps prefer US (NWS coverage).
pub fn guess_country(lat: f64, lon: f64) -> &'static str {
    let in_us = (24.0..=49.4).contains(&lat) && (-125.0..=-66.5).contains(&lon);
    let in_ca = (41.5..=84.0).contains(&lat) && (-141.5..=-52.0).contains(&lon);
    if in_us {
        "US"
    } else if in_ca {
        "CA"
    } else {
        ""
    }
}

/// Map a free-text forecast phrase (ECCC citypage, NWS shortForecast, station
/// text) to a WMO weather code. Heuristic but stable and easy to test.
pub fn text_to_wmo(text: &str) -> i64 {
    let t = text.to_lowercase();
    let has = |k: &str| t.contains(k);
    if has("thunder") || has("t-storm") || has("tstorm") {
        return 95;
    }
    if has("freezing rain") || has("freezing drizzle") || has("ice pellets") || has("ice pellet") {
        return 67;
    }
    if has("blowing snow") || has("heavy snow") || has("snowfall warning") {
        return 75;
    }
    if has("snow") || has("flurr") {
        // Slight vs moderate vs heavy from wording.
        if has("heavy") {
            return 75;
        }
        if has("slight") || has("light") || has("chance") || has("risk") || has("flurr") {
            return 71;
        }
        return 73;
    }
    if has("shower") {
        if has("violent") || has("heavy") {
            return 82;
        }
        if has("risk") || has("chance") || has("slight") || has("few") || has("isolated") {
            return 80;
        }
        return 81;
    }
    if has("drizzle") || has("periods of light rain") || has("light rain") {
        return 53;
    }
    if has("rain") {
        if has("heavy") || has("significant") {
            return 65;
        }
        if has("risk") || has("chance") {
            return 61;
        }
        return 63;
    }
    if has("fog") || has("mist") || has("haze") {
        return 45;
    }
    if has("partly") || has("mix of sun") || has("mostly cloudy") || has("mainly cloudy") || has("considerable cloud") || has("cloudy periods") {
        return 2;
    }
    if has("sunny") || has("clear") || has("mainly sunny") || has("a mix of sun") {
        return 1;
    }
    if has("cloudy") || has("overcast") {
        return 3;
    }
    2
}

// ---------- Chain ----------

/// Fetch official first (when available for the country) and third-party
/// always (for cross-check and fallback). Each source has its own cache entry.
pub async fn fetch_forecast_sources(
    client: &reqwest::Client,
    cache: &Cache,
    loc: &SavedLocation,
    official_first: bool,
    now: i64,
) -> ChainResult {
    let mut out = ChainResult::default();

    if official_first {
        let cc = loc.country_code.to_ascii_uppercase();
        if cc == "CA" {
            let info = SourceId::EcccCitypage.info();
            let res = cached_fetch(cache, &format!("eccc_citypage_{}", loc.key()), FORECAST_TTL, now, || {
                eccc::fetch_citypage(client, loc.latitude, loc.longitude, &loc.timezone, now)
            })
            .await;
            push_or_error(&mut out, info, res, now);
        } else if cc == "US" {
            let info = SourceId::Nws.info();
            let res = cached_fetch(cache, &format!("nws_{}", loc.key()), FORECAST_TTL, now, || {
                nws::fetch_nws_forecast(client, loc.latitude, loc.longitude, &loc.timezone, now)
            })
            .await;
            push_or_error(&mut out, info, res, now);
        }
    }

    // Third-party: always fetched. It is the cross-check partner and the fallback.
    let info = SourceId::OpenMeteo.info();
    let res = cached_fetch(cache, &format!("forecast_{}", loc.key()), FORECAST_TTL, now, || {
        open_meteo::fetch_forecast(client, loc.latitude, loc.longitude, now)
    })
    .await;
    push_or_error(&mut out, info, res, now);

    out.sources.sort_by_key(|s| match s.source.tier {
        Tier::Official => 0,
        Tier::ThirdParty => 1,
    });
    out
}

fn push_or_error(out: &mut ChainResult, info: SourceInfo, res: Result<(WeatherData, bool), String>, now: i64) {
    match res {
        Ok((mut data, stale)) => {
            // A cached hit keeps the original fetch time; `now` is only a fallback.
            if data.fetched_at == 0 {
                data.fetched_at = now;
            }
            out.sources.push(ForecastSource { source: info, data, stale });
        }
        Err(e) => out.errors.push((info, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_info_labels() {
        let eccc = SourceId::EcccCitypage.info();
        assert_eq!(eccc.tier, Tier::Official);
        assert_eq!(eccc.tag(), "ECCC·OFF");
        assert_eq!(eccc.label(), "ECCC citypage (GeoMet) [OFFICIAL]");
        let om = SourceId::OpenMeteo.info();
        assert_eq!(om.tier, Tier::ThirdParty);
        assert_eq!(om.tag(), "OPENMETEO·3P");
        assert_eq!(SourceId::EcccRadar.info().tier, Tier::Official);
        assert_eq!(SourceId::RainViewer.info().tier, Tier::ThirdParty);
    }

    #[test]
    fn text_to_wmo_covers_common_phrases() {
        assert_eq!(text_to_wmo("Chance of flurries"), 71);
        assert_eq!(text_to_wmo("Periods of snow"), 73);
        assert_eq!(text_to_wmo("Heavy snow and blowing snow"), 75);
        assert_eq!(text_to_wmo("Light Snow and Blowing Snow"), 75);
        assert_eq!(text_to_wmo("Freezing rain mixed with ice pellets"), 67);
        assert_eq!(text_to_wmo("Chance of showers"), 80);
        assert_eq!(text_to_wmo("Rain at times heavy"), 65);
        assert_eq!(text_to_wmo("Risk of thunderstorms"), 95);
        assert_eq!(text_to_wmo("Mainly cloudy"), 2);
        assert_eq!(text_to_wmo("Overcast"), 3);
        assert_eq!(text_to_wmo("Sunny"), 1);
        assert_eq!(text_to_wmo("Light rain"), 53);
        assert_eq!(text_to_wmo("Fog patches"), 45);
    }

    #[test]
    fn compass_and_distance_helpers() {
        assert_eq!(compass_to_deg("NW"), Some(315.0));
        assert_eq!(compass_to_deg("N"), Some(0.0));
        assert_eq!(compass_to_deg("NNW"), Some(337.5));
        assert_eq!(compass_to_deg("sideways"), None);
        // Winnipeg to Brandon, MB is about 200 km.
        let d = haversine_km(49.8951, -97.1384, 49.8485, -99.9501);
        assert!((d - 200.0).abs() < 12.0, "d={d}");
        assert_eq!(haversine_km(49.89, -97.13, 49.89, -97.13), 0.0);
    }

    #[test]
    fn guess_country_basics() {
        assert_eq!(guess_country(49.8951, -97.1384), "CA");
        assert_eq!(guess_country(46.8772, -96.7898), "US");
        assert_eq!(guess_country(51.5074, -0.1278), "");
        assert_eq!(guess_country(-33.86, 151.2), "");
    }

    #[test]
    fn timezone_helpers() {
        let tz = parse_tz("America/Winnipeg");
        assert!(tz.is_some());
        assert!(parse_tz("Not/AZone").is_none());
        // 2026-12-24T11:00:00Z is 05:00 in Winnipeg (CST, UTC-6 in December).
        let utc = parse_rfc3339_utc("2026-12-24T11:00:00Z").unwrap();
        let local = utc_to_local(utc, tz);
        assert_eq!(local.format("%Y-%m-%d %H:%M").to_string(), "2026-12-24 05:00");
        assert_eq!(tz_offset_seconds(tz, utc), -6 * 3600);
        // Without a timezone, UTC is used.
        assert_eq!(utc_to_local(utc, None).format("%H:%M").to_string(), "11:00");
        assert_eq!(tz_offset_seconds(None, utc), 0);
    }
}
