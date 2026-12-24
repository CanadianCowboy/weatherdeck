//! Auto-detect the machine location (first run, `--locate`, or the UI
//! "Detect location" action).
//!
//! Order:
//! 1. IP geolocation with a short timeout: ipapi.co, then ipinfo.io (key-less).
//! 2. Local fallback: system timezone -> nearest main city from a built-in
//!    city table (works offline, no network).
//! 3. Last resort: Winnipeg, with a clear note that detection failed.

use std::time::Duration;

use serde_json::Value;

use crate::config::{Config, SavedLocation};

/// Per-request timeout for the IP geolocation lookups (keep startup fast).
pub const IP_TIMEOUT: Duration = Duration::from_millis(2500);
pub const IPAPI_URL: &str = "https://ipapi.co/json/";
pub const IPINFO_URL: &str = "https://ipinfo.io/json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectSource {
    IpApi,
    IpInfo,
    Timezone,
    Fallback,
}

impl DetectSource {
    pub fn label(self) -> &'static str {
        match self {
            DetectSource::IpApi => "ipapi.co",
            DetectSource::IpInfo => "ipinfo.io",
            DetectSource::Timezone => "system timezone",
            DetectSource::Fallback => "fallback",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub location: SavedLocation,
    pub source: DetectSource,
    /// Plain-language line shown in the status bar / report.
    pub note: String,
    /// True when both IP lookup and timezone fallback failed (Winnipeg used).
    pub failed: bool,
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").trim().to_string()
}

fn num(v: &Value, key: &str) -> Option<f64> {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(t)) => t.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn valid_coords(lat: f64, lon: f64) -> bool {
    lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)
}

/// English country name for common ISO codes (ipinfo only returns the code).
pub fn country_name(code: &str) -> String {
    let c = code.trim().to_ascii_uppercase();
    let name = match c.as_str() {
        "CA" => "Canada",
        "US" => "United States",
        "MX" => "Mexico",
        "GB" => "United Kingdom",
        "IE" => "Ireland",
        "FR" => "France",
        "DE" => "Germany",
        "ES" => "Spain",
        "IT" => "Italy",
        "NL" => "Netherlands",
        "BE" => "Belgium",
        "CH" => "Switzerland",
        "AT" => "Austria",
        "SE" => "Sweden",
        "NO" => "Norway",
        "DK" => "Denmark",
        "FI" => "Finland",
        "PL" => "Poland",
        "CZ" => "Czechia",
        "HU" => "Hungary",
        "GR" => "Greece",
        "TR" => "Turkey",
        "RU" => "Russia",
        "PT" => "Portugal",
        "BR" => "Brazil",
        "AR" => "Argentina",
        "CL" => "Chile",
        "CO" => "Colombia",
        "PE" => "Peru",
        "AU" => "Australia",
        "NZ" => "New Zealand",
        "JP" => "Japan",
        "KR" => "South Korea",
        "CN" => "China",
        "TW" => "Taiwan",
        "HK" => "Hong Kong",
        "SG" => "Singapore",
        "TH" => "Thailand",
        "IN" => "India",
        "PK" => "Pakistan",
        "BD" => "Bangladesh",
        "AE" => "United Arab Emirates",
        "IL" => "Israel",
        "ZA" => "South Africa",
        "NG" => "Nigeria",
        "KE" => "Kenya",
        "EG" => "Egypt",
        _ => return c,
    };
    name.to_string()
}

/// Parse an ipapi.co `/json/` response.
pub fn parse_ipapi(v: &Value) -> Result<SavedLocation, String> {
    if let Some(err) = v.get("error") {
        let truthy = err.as_bool().unwrap_or(false) || err.is_object();
        if truthy {
            let msg = v
                .get("reason")
                .and_then(|x| x.as_str())
                .or_else(|| err.get("message").and_then(|x| x.as_str()))
                .unwrap_or("ipapi.co returned an error");
            return Err(msg.to_string());
        }
    }
    let lat = num(v, "latitude").ok_or("ipapi.co: missing latitude")?;
    let lon = num(v, "longitude").ok_or("ipapi.co: missing longitude")?;
    if !valid_coords(lat, lon) {
        return Err("ipapi.co: coordinates out of range".into());
    }
    let city = s(v, "city");
    let region = s(v, "region");
    let name = if !city.is_empty() {
        city
    } else if !region.is_empty() {
        region.clone()
    } else {
        return Err("ipapi.co: missing city".into());
    };
    let mut cc = s(v, "country_code").to_ascii_uppercase();
    if cc.is_empty() {
        cc = crate::sources::guess_country(lat, lon).to_string();
    }
    let mut country = s(v, "country_name");
    if country.is_empty() && !cc.is_empty() {
        country = country_name(&cc);
    }
    let mut timezone = s(v, "timezone");
    if timezone.is_empty() {
        timezone = system_timezone().unwrap_or_else(|| "UTC".into());
    }
    Ok(SavedLocation {
        name,
        region,
        country,
        country_code: cc,
        latitude: lat,
        longitude: lon,
        timezone,
        home: true,
    })
}

/// Parse an ipinfo.io `/json` response (`loc` is "lat,lon", `country` is a code).
pub fn parse_ipinfo(v: &Value) -> Result<SavedLocation, String> {
    if v.get("bogon").and_then(|b| b.as_bool()).unwrap_or(false) {
        return Err("ipinfo.io: bogon address (private network)".into());
    }
    let loc = s(v, "loc");
    let (lat_s, lon_s) = loc.split_once(',').ok_or("ipinfo.io: missing loc")?;
    let lat: f64 = lat_s.trim().parse().map_err(|_| "ipinfo.io: bad latitude")?;
    let lon: f64 = lon_s.trim().parse().map_err(|_| "ipinfo.io: bad longitude")?;
    if !valid_coords(lat, lon) {
        return Err("ipinfo.io: coordinates out of range".into());
    }
    let city = s(v, "city");
    let region = s(v, "region");
    let name = if !city.is_empty() {
        city
    } else if !region.is_empty() {
        region.clone()
    } else {
        return Err("ipinfo.io: missing city".into());
    };
    let mut cc = s(v, "country").to_ascii_uppercase();
    if cc.is_empty() {
        cc = crate::sources::guess_country(lat, lon).to_string();
    }
    let mut timezone = s(v, "timezone");
    if timezone.is_empty() {
        timezone = system_timezone().unwrap_or_else(|| "UTC".into());
    }
    Ok(SavedLocation {
        name,
        region,
        country: country_name(&cc),
        country_code: cc,
        latitude: lat,
        longitude: lon,
        timezone,
        home: true,
    })
}

/// Local offline fallback table: system timezone -> main city.
/// (timezone, name, region, country, country code, lat, lon)
const CITIES: &[(&str, &str, &str, &str, &str, f64, f64)] = &[
    ("America/Winnipeg", "Winnipeg", "Manitoba", "Canada", "CA", 49.8951, -97.1384),
    ("America/Toronto", "Toronto", "Ontario", "Canada", "CA", 43.6532, -79.3832),
    ("America/Vancouver", "Vancouver", "British Columbia", "Canada", "CA", 49.2827, -123.1207),
    ("America/Edmonton", "Edmonton", "Alberta", "Canada", "CA", 53.5461, -113.4938),
    ("America/Halifax", "Halifax", "Nova Scotia", "Canada", "CA", 44.6488, -63.5752),
    ("America/St_Johns", "St. John's", "Newfoundland and Labrador", "Canada", "CA", 47.5615, -52.7126),
    ("America/New_York", "New York", "New York", "United States", "US", 40.7128, -74.0060),
    ("America/Chicago", "Chicago", "Illinois", "United States", "US", 41.8781, -87.6298),
    ("America/Denver", "Denver", "Colorado", "United States", "US", 39.7392, -104.9903),
    ("America/Phoenix", "Phoenix", "Arizona", "United States", "US", 33.4484, -112.0740),
    ("America/Los_Angeles", "Los Angeles", "California", "United States", "US", 34.0522, -118.2437),
    ("America/Anchorage", "Anchorage", "Alaska", "United States", "US", 61.2181, -149.9003),
    ("Pacific/Honolulu", "Honolulu", "Hawaii", "United States", "US", 21.3069, -157.8583),
    ("America/Mexico_City", "Mexico City", "Mexico City", "Mexico", "MX", 19.4326, -99.1332),
    ("America/Sao_Paulo", "Sao Paulo", "Sao Paulo", "Brazil", "BR", -23.5505, -46.6333),
    ("America/Argentina/Buenos_Aires", "Buenos Aires", "Buenos Aires", "Argentina", "AR", -34.6037, -58.3816),
    ("America/Bogota", "Bogota", "Bogota", "Colombia", "CO", 4.7110, -74.0721),
    ("America/Lima", "Lima", "Lima", "Peru", "PE", -12.0464, -77.0428),
    ("America/Santiago", "Santiago", "Santiago", "Chile", "CL", -33.4489, -70.6693),
    ("Europe/London", "London", "England", "United Kingdom", "GB", 51.5074, -0.1278),
    ("Europe/Dublin", "Dublin", "Leinster", "Ireland", "IE", 53.3498, -6.2603),
    ("Europe/Paris", "Paris", "Ile-de-France", "France", "FR", 48.8566, 2.3522),
    ("Europe/Berlin", "Berlin", "Berlin", "Germany", "DE", 52.5200, 13.4050),
    ("Europe/Madrid", "Madrid", "Madrid", "Spain", "ES", 40.4168, -3.7038),
    ("Europe/Rome", "Rome", "Lazio", "Italy", "IT", 41.9028, 12.4964),
    ("Europe/Amsterdam", "Amsterdam", "North Holland", "Netherlands", "NL", 52.3676, 4.9041),
    ("Europe/Brussels", "Brussels", "Brussels", "Belgium", "BE", 50.8503, 4.3517),
    ("Europe/Zurich", "Zurich", "Zurich", "Switzerland", "CH", 47.3769, 8.5417),
    ("Europe/Vienna", "Vienna", "Vienna", "Austria", "AT", 48.2082, 16.3738),
    ("Europe/Stockholm", "Stockholm", "Stockholm", "Sweden", "SE", 59.3293, 18.0686),
    ("Europe/Oslo", "Oslo", "Oslo", "Norway", "NO", 59.9139, 10.7522),
    ("Europe/Copenhagen", "Copenhagen", "Capital Region", "Denmark", "DK", 55.6761, 12.5683),
    ("Europe/Helsinki", "Helsinki", "Uusimaa", "Finland", "FI", 60.1699, 24.9384),
    ("Europe/Warsaw", "Warsaw", "Masovia", "Poland", "PL", 52.2297, 21.0122),
    ("Europe/Prague", "Prague", "Prague", "Czechia", "CZ", 50.0755, 14.4378),
    ("Europe/Budapest", "Budapest", "Budapest", "Hungary", "HU", 47.4979, 19.0402),
    ("Europe/Athens", "Athens", "Attica", "Greece", "GR", 37.9838, 23.7275),
    ("Europe/Istanbul", "Istanbul", "Istanbul", "Turkey", "TR", 41.0082, 28.9784),
    ("Europe/Moscow", "Moscow", "Moscow", "Russia", "RU", 55.7558, 37.6173),
    ("Europe/Lisbon", "Lisbon", "Lisbon", "Portugal", "PT", 38.7223, -9.1393),
    ("Africa/Cairo", "Cairo", "Cairo", "Egypt", "EG", 30.0444, 31.2357),
    ("Africa/Lagos", "Lagos", "Lagos", "Nigeria", "NG", 6.5244, 3.3792),
    ("Africa/Johannesburg", "Johannesburg", "Gauteng", "South Africa", "ZA", -26.2041, 28.0473),
    ("Africa/Nairobi", "Nairobi", "Nairobi", "Kenya", "KE", -1.2921, 36.8219),
    ("Asia/Dubai", "Dubai", "Dubai", "United Arab Emirates", "AE", 25.2048, 55.2708),
    ("Asia/Kolkata", "Mumbai", "Maharashtra", "India", "IN", 19.0760, 72.8777),
    ("Asia/Karachi", "Karachi", "Sindh", "Pakistan", "PK", 24.8607, 67.0011),
    ("Asia/Dhaka", "Dhaka", "Dhaka", "Bangladesh", "BD", 23.8103, 90.4125),
    ("Asia/Bangkok", "Bangkok", "Bangkok", "Thailand", "TH", 13.7563, 100.5018),
    ("Asia/Singapore", "Singapore", "Singapore", "Singapore", "SG", 1.3521, 103.8198),
    ("Asia/Hong_Kong", "Hong Kong", "Hong Kong", "Hong Kong", "HK", 22.3193, 114.1694),
    ("Asia/Shanghai", "Shanghai", "Shanghai", "China", "CN", 31.2304, 121.4737),
    ("Asia/Taipei", "Taipei", "Taipei", "Taiwan", "TW", 25.0330, 121.5654),
    ("Asia/Seoul", "Seoul", "Seoul", "South Korea", "KR", 37.5665, 126.9780),
    ("Asia/Tokyo", "Tokyo", "Tokyo", "Japan", "JP", 35.6762, 139.6503),
    ("Asia/Jerusalem", "Jerusalem", "Jerusalem", "Israel", "IL", 31.7683, 35.2137),
    ("Australia/Sydney", "Sydney", "New South Wales", "Australia", "AU", -33.8688, 151.2093),
    ("Australia/Melbourne", "Melbourne", "Victoria", "Australia", "AU", -37.8136, 144.9631),
    ("Australia/Brisbane", "Brisbane", "Queensland", "Australia", "AU", -27.4698, 153.0251),
    ("Australia/Perth", "Perth", "Western Australia", "Australia", "AU", -31.9505, 115.8605),
    ("Australia/Adelaide", "Adelaide", "South Australia", "Australia", "AU", -34.9285, 138.6007),
    ("Pacific/Auckland", "Auckland", "Auckland", "New Zealand", "NZ", -36.8485, 174.7633),
];

/// Nearest main city for a system timezone name (local fallback).
pub fn city_for_timezone(tz: &str) -> Option<SavedLocation> {
    let t = tz.trim();
    if t.is_empty() {
        return None;
    }
    // Common aliases and link names seen in /etc/timezone.
    let canonical = match t {
        "America/Regina" | "America/Swift_Current" | "America/Rainy_River" | "America/Rankin_Inlet" | "America/Resolute" => "America/Winnipeg",
        "America/Calgary" | "America/Peace_River" | "America/Yellowknife" | "America/Inuvik" | "America/Cambridge_Bay" => "America/Edmonton",
        "America/Montreal" | "America/Nipigon" | "America/Thunder_Bay" | "America/Iqaluit" | "America/Pangnirtung" => "America/Toronto",
        "Asia/Calcutta" => "Asia/Kolkata",
        "Asia/Saigon" => "Asia/Bangkok",
        "Europe/Kiev" | "Europe/Kyiv" => "Europe/Moscow",
        "UTC" | "Etc/UTC" | "GMT" | "Etc/GMT" | "UCT" | "Etc/UCT" => "Europe/London",
        other => other,
    };
    CITIES.iter().find(|c| c.0 == canonical).map(|c| SavedLocation {
        name: c.1.into(),
        region: c.2.into(),
        country: c.3.into(),
        country_code: c.4.into(),
        latitude: c.5,
        longitude: c.6,
        timezone: c.0.into(),
        home: true,
    })
}

/// Extract a zone name from a zoneinfo path like `/usr/share/zoneinfo/Europe/Paris`.
pub fn tz_from_zoneinfo_path(path: &str) -> Option<String> {
    let idx = path.find("zoneinfo/")?;
    let tz = path[idx + "zoneinfo/".len()..].trim_matches('/');
    if tz.is_empty() || tz.starts_with("posix/") || tz.starts_with("right/") {
        return None;
    }
    Some(tz.to_string())
}

/// Read the machine timezone from the environment or the OS files.
pub fn system_timezone() -> Option<String> {
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim().trim_start_matches(':');
        if !tz.is_empty() && tz.contains('/') {
            return Some(tz.to_string());
        }
    }
    if let Ok(text) = std::fs::read_to_string("/etc/timezone") {
        let tz = text.trim();
        if !tz.is_empty() {
            return Some(tz.to_string());
        }
    }
    for p in ["/etc/localtime", "/usr/local/etc/localtime", "/var/db/timezone/localtime"] {
        if let Ok(target) = std::fs::read_link(p) {
            if let Some(tz) = tz_from_zoneinfo_path(&target.to_string_lossy()) {
                return Some(tz);
            }
        }
    }
    None
}

/// Last-resort location (Winnipeg) with a note explaining what failed.
pub fn fallback_detection(reason: &str) -> Detection {
    let mut loc = SavedLocation::winnipeg();
    loc.home = true;
    Detection {
        location: loc,
        source: DetectSource::Fallback,
        note: format!("Location detection failed ({reason}); using Winnipeg as fallback"),
        failed: true,
    }
}

fn ok_detection(loc: SavedLocation, source: DetectSource, how: String) -> Detection {
    let note = format!("Detected {} via {how} ({:.2}, {:.2})", loc.label(), loc.latitude, loc.longitude);
    Detection { location: loc, source, note, failed: false }
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .timeout(IP_TIMEOUT)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| if e.is_timeout() { "timeout".to_string() } else { e.to_string() })?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    resp.json::<Value>().await.map_err(|e| format!("bad JSON: {e}"))
}

/// Run detection with explicit URL/timezone inputs (used by tests).
pub async fn detect_with(client: &reqwest::Client, ipapi_url: &str, ipinfo_url: &str, tz: Option<String>) -> Detection {
    let mut last_err;
    match fetch_json(client, ipapi_url).await {
        Ok(v) => match parse_ipapi(&v) {
            Ok(loc) => return ok_detection(loc, DetectSource::IpApi, "ipapi.co".into()),
            Err(e) => last_err = e,
        },
        Err(e) => last_err = format!("ipapi.co {e}"),
    }
    match fetch_json(client, ipinfo_url).await {
        Ok(v) => match parse_ipinfo(&v) {
            Ok(loc) => return ok_detection(loc, DetectSource::IpInfo, "ipinfo.io".into()),
            Err(e) => last_err = format!("{last_err}; {e}"),
        },
        Err(e) => last_err = format!("{last_err}; ipinfo.io {e}"),
    }
    if let Some(tz) = tz {
        if let Some(loc) = city_for_timezone(&tz) {
            return ok_detection(loc, DetectSource::Timezone, format!("system timezone {tz}"));
        }
        last_err = format!("{last_err}; unknown system timezone {tz}");
    }
    fallback_detection(&last_err)
}

/// Detect the machine location (IP first, system timezone fallback, Winnipeg last).
pub async fn detect(client: &reqwest::Client) -> Detection {
    detect_with(client, IPAPI_URL, IPINFO_URL, system_timezone()).await
}

/// Save a detection into the config as the home station.
/// Returns the index of the home location after the update.
pub fn apply_detection(cfg: &mut Config, det: &Detection) -> usize {
    for l in cfg.locations.iter_mut() {
        l.home = false;
    }
    let new = &det.location;
    // Prefer an existing entry with the same place name and country code
    // (keeps a user-renamed station listed once). Otherwise match by key.
    let existing = cfg
        .locations
        .iter()
        .position(|l| l.name.eq_ignore_ascii_case(&new.name) && l.country_code.eq_ignore_ascii_case(&new.country_code))
        .or_else(|| cfg.locations.iter().position(|l| l.key() == new.key()));
    match existing {
        Some(i) => {
            let keep_name = cfg.locations[i].name.clone();
            let keep_region = if cfg.locations[i].region.is_empty() { new.region.clone() } else { cfg.locations[i].region.clone() };
            let mut loc = new.clone();
            if keep_name.eq_ignore_ascii_case(&new.name) {
                loc.name = keep_name;
            }
            if loc.region.is_empty() {
                loc.region = keep_region;
            }
            loc.home = true;
            cfg.locations[i] = loc;
            i
        }
        None => {
            let mut loc = new.clone();
            loc.home = true;
            cfg.locations.insert(0, loc);
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ipapi_fixture() {
        let v = json!({
            "ip": "203.0.113.9",
            "city": "Winnipeg",
            "region": "Manitoba",
            "country_name": "Canada",
            "country_code": "CA",
            "latitude": 49.8951,
            "longitude": -97.1384,
            "timezone": "America/Winnipeg"
        });
        let loc = parse_ipapi(&v).unwrap();
        assert_eq!(loc.name, "Winnipeg");
        assert_eq!(loc.label(), "Winnipeg, Manitoba");
        assert_eq!(loc.country, "Canada");
        assert_eq!(loc.country_code, "CA");
        assert_eq!(loc.timezone, "America/Winnipeg");
        assert!(loc.home);
        // Error response.
        let err = json!({"error": true, "reason": "RateLimited", "message": "slow down"});
        assert!(parse_ipapi(&err).is_err());
        // Missing coordinates / bad range.
        assert!(parse_ipapi(&json!({"city": "Nowhere"})).is_err());
        assert!(parse_ipapi(&json!({"city": "X", "latitude": 999.0, "longitude": 0.0})).is_err());
    }

    #[test]
    fn parses_ipinfo_fixture() {
        let v = json!({
            "ip": "203.0.113.9",
            "city": "Fargo",
            "region": "North Dakota",
            "country": "US",
            "loc": "46.8772,-96.7898",
            "timezone": "America/Chicago"
        });
        let loc = parse_ipinfo(&v).unwrap();
        assert_eq!(loc.name, "Fargo");
        assert_eq!(loc.region, "North Dakota");
        assert_eq!(loc.country, "United States");
        assert_eq!(loc.country_code, "US");
        assert!((loc.latitude - 46.8772).abs() < 1e-6);
        assert!((loc.longitude + 96.7898).abs() < 1e-6);
        assert_eq!(loc.timezone, "America/Chicago");
        assert!(parse_ipinfo(&json!({"bogon": true})).is_err());
        assert!(parse_ipinfo(&json!({"city": "X", "loc": "not-a-loc"})).is_err());
    }

    #[test]
    fn timezone_fallback_picks_the_main_city() {
        assert_eq!(city_for_timezone("America/Winnipeg").unwrap().name, "Winnipeg");
        assert_eq!(city_for_timezone("Europe/Paris").unwrap().name, "Paris");
        assert_eq!(city_for_timezone("Asia/Tokyo").unwrap().name, "Tokyo");
        assert_eq!(city_for_timezone("Australia/Sydney").unwrap().name, "Sydney");
        // Link names used in some distros resolve to a real city.
        assert!(city_for_timezone("Asia/Calcutta").is_some());
        assert_eq!(city_for_timezone("America/Regina").unwrap().name, "Winnipeg");
        assert!(city_for_timezone("Not/AZone").is_none());
        assert!(city_for_timezone("").is_none());
    }

    #[test]
    fn zoneinfo_path_and_country_names() {
        assert_eq!(tz_from_zoneinfo_path("../usr/share/zoneinfo/Europe/Paris").as_deref(), Some("Europe/Paris"));
        assert_eq!(tz_from_zoneinfo_path("/usr/share/zoneinfo/America/Winnipeg").as_deref(), Some("America/Winnipeg"));
        assert_eq!(tz_from_zoneinfo_path("/etc/localtime"), None);
        assert_eq!(country_name("ca"), "Canada");
        assert_eq!(country_name("ZZ"), "ZZ");
    }

    #[test]
    fn fallback_is_winnipeg_with_a_clear_note() {
        let det = fallback_detection("timeout");
        assert!(det.failed);
        assert_eq!(det.source, DetectSource::Fallback);
        assert_eq!(det.location.name, "Winnipeg");
        assert!(det.location.home);
        assert!(det.note.contains("Winnipeg") && det.note.contains("timeout"), "{}", det.note);
    }

    #[test]
    fn apply_detection_marks_home_and_avoids_duplicates() {
        let mut cfg = Config::default();
        let det = Detection {
            location: SavedLocation {
                name: "Winnipeg".into(),
                region: "Manitoba".into(),
                country: "Canada".into(),
                country_code: "CA".into(),
                latitude: 49.88,
                longitude: -97.14,
                timezone: "America/Winnipeg".into(),
                home: true,
            },
            source: DetectSource::IpApi,
            note: "x".into(),
            failed: false,
        };
        let idx = apply_detection(&mut cfg, &det);
        assert_eq!(idx, 0);
        assert_eq!(cfg.locations.len(), 1, "Winnipeg must not be duplicated");
        assert!(cfg.locations[0].home);
        assert!((cfg.locations[0].latitude - 49.88).abs() < 1e-9);
        // Detecting a different city inserts it at the front as the home station
        // and clears the old home flag.
        let det2 = Detection {
            location: SavedLocation {
                name: "Fargo".into(),
                region: "North Dakota".into(),
                country: "United States".into(),
                country_code: "US".into(),
                latitude: 46.8772,
                longitude: -96.7898,
                timezone: "America/Chicago".into(),
                home: true,
            },
            source: DetectSource::IpInfo,
            note: "x".into(),
            failed: false,
        };
        let idx2 = apply_detection(&mut cfg, &det2);
        assert_eq!(idx2, 0);
        assert_eq!(cfg.locations.len(), 2);
        assert_eq!(cfg.locations[0].name, "Fargo");
        assert!(cfg.locations[0].home);
        assert!(!cfg.locations[1].home, "old home flag must be cleared");
    }

    /// Tiny one-shot HTTP server for the detection-order tests.
    async fn serve_once(status: u16, body: String) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}/json/")
    }

    #[tokio::test]
    async fn detect_prefers_ipapi_then_ipinfo_then_timezone() {
        let client = crate::api::client();
        // ipapi OK.
        let good = json!({"city":"Winnipeg","region":"Manitoba","country_name":"Canada","country_code":"CA","latitude":49.8951,"longitude":-97.1384,"timezone":"America/Winnipeg"}).to_string();
        let url = serve_once(200, good.clone()).await;
        let det = detect_with(&client, &url, "http://127.0.0.1:1/never", None).await;
        assert_eq!(det.source, DetectSource::IpApi);
        assert_eq!(det.location.name, "Winnipeg");
        assert!(det.note.contains("ipapi.co"), "{}", det.note);
        // ipapi fails (HTTP 500), ipinfo OK.
        let bad = serve_once(500, "oops".into()).await;
        let info = json!({"city":"Fargo","region":"North Dakota","country":"US","loc":"46.8772,-96.7898","timezone":"America/Chicago"}).to_string();
        let info_url = serve_once(200, info).await;
        let det = detect_with(&client, &bad, &info_url, Some("Europe/Paris".into())).await;
        assert_eq!(det.source, DetectSource::IpInfo);
        assert_eq!(det.location.name, "Fargo");
        assert!(det.note.contains("ipinfo.io"), "{}", det.note);
        // Both IP lookups fail -> system timezone city.
        let det = detect_with(&client, &bad, &bad, Some("Europe/Paris".into())).await;
        assert_eq!(det.source, DetectSource::Timezone);
        assert_eq!(det.location.name, "Paris");
        assert!(det.note.contains("Europe/Paris"), "{}", det.note);
        assert!(!det.failed);
        // Everything fails -> Winnipeg fallback with note.
        let det = detect_with(&client, &bad, &bad, None).await;
        assert!(det.failed);
        assert_eq!(det.source, DetectSource::Fallback);
        assert_eq!(det.location.name, "Winnipeg");
        assert!(det.note.contains("using Winnipeg"), "{}", det.note);
    }
}
