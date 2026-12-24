//! Tactical readouts: station IDs, Maidenhead grid references, UTC and local
//! clocks, and coordinate formatting. Pure functions, no I/O.

use chrono::{DateTime, Utc};

use crate::config::SavedLocation;
use crate::sources::{parse_tz, tz_offset_seconds, utc_to_local};

/// Station identifier for the header, e.g. "CA-WIN-70".
/// Country code + first three letters of the place + two digits from the coordinates.
pub fn station_id(loc: &SavedLocation) -> String {
    let cc: String = if loc.country_code.trim().is_empty() {
        "XX".into()
    } else {
        loc.country_code.trim().to_ascii_uppercase().chars().take(2).collect()
    };
    let letters: String = loc
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(3)
        .collect::<String>()
        .to_ascii_uppercase();
    let letters = if letters.is_empty() { "LOC".to_string() } else { format!("{letters:<3}") };
    let num = ((loc.latitude.abs() * 10.0 + loc.longitude.abs() * 10.0).round() as i64).rem_euclid(100);
    format!("{cc}-{letters}-{num:02}")
}

/// Six-character Maidenhead grid locator, e.g. Winnipeg -> "EN19kv".
pub fn maidenhead(lat: f64, lon: f64) -> String {
    let lon = lon.clamp(-180.0, 179.999_9) + 180.0;
    let lat = lat.clamp(-90.0, 89.999_9) + 90.0;
    let f1 = (lon / 20.0) as u8;
    let f2 = (lat / 10.0) as u8;
    let rem_lon = lon - f1 as f64 * 20.0;
    let rem_lat = lat - f2 as f64 * 10.0;
    let d1 = (rem_lon / 2.0) as u8;
    let d2 = (rem_lat / 1.0) as u8;
    let sub_lon = rem_lon - d1 as f64 * 2.0;
    let sub_lat = rem_lat - d2 as f64;
    let s1 = (sub_lon * 12.0).min(23.0) as u8;
    let s2 = (sub_lat * 24.0).min(23.0) as u8;
    format!(
        "{}{}{}{}{}{}",
        (b'A' + f1) as char,
        (b'A' + f2) as char,
        d1,
        d2,
        (b'a' + s1) as char,
        (b'a' + s2) as char
    )
}

/// "49.90N 97.14W"
pub fn fmt_latlon(lat: f64, lon: f64) -> String {
    format!(
        "{:.2}{} {:.2}{}",
        lat.abs(),
        if lat >= 0.0 { "N" } else { "S" },
        lon.abs(),
        if lon >= 0.0 { "E" } else { "W" }
    )
}

/// "49.90,-97.14" (compact, for copy actions).
pub fn fmt_latlon_compact(lat: f64, lon: f64) -> String {
    format!("{:.2},{:.2}", lat, lon)
}

fn utc_dt(unix: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(unix, 0).unwrap_or_else(Utc::now)
}

/// Full UTC timestamp: "2026-12-24 17:12:05Z".
pub fn fmt_utc(unix: i64) -> String {
    utc_dt(unix).format("%Y-%m-%d %H:%M:%SZ").to_string()
}

/// UTC clock: "17:12:05Z".
pub fn fmt_utc_clock(unix: i64) -> String {
    utc_dt(unix).format("%H:%M:%SZ").to_string()
}

/// Local clock at the location's time zone: "11:12:05" (falls back to UTC).
pub fn fmt_local_clock(unix: i64, tz_name: &str) -> String {
    utc_to_local(utc_dt(unix), parse_tz(tz_name)).format("%H:%M:%S").to_string()
}

/// Local date and time: "2026-12-24 11:12".
pub fn fmt_local_datetime(unix: i64, tz_name: &str) -> String {
    utc_to_local(utc_dt(unix), parse_tz(tz_name)).format("%Y-%m-%d %H:%M").to_string()
}

/// UTC offset label: "UTC-6", "UTC+5:30", "UTC+0".
pub fn tz_label(tz_name: &str, unix: i64) -> String {
    let off = tz_offset_seconds(parse_tz(tz_name), utc_dt(unix));
    let sign = if off < 0 { '-' } else { '+' };
    let a = off.abs();
    let (h, m) = (a / 3600, (a % 3600) / 60);
    if m == 0 {
        format!("UTC{sign}{h}")
    } else {
        format!("UTC{sign}{h}:{m:02}")
    }
}

/// Local "HH:MM" for an arbitrary unix time at this location.
pub fn fmt_local_hhmm(unix: i64, tz_name: &str) -> String {
    utc_to_local(utc_dt(unix), parse_tz(tz_name)).format("%H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_id_shape_and_stability() {
        let w = SavedLocation::winnipeg();
        let id = station_id(&w);
        assert!(id.starts_with("CA-WIN-"), "{id}");
        assert_eq!(id.len(), 9, "{id}");
        // Missing country still yields a valid ID.
        let mut odd = SavedLocation::winnipeg();
        odd.country_code.clear();
        odd.name = "  ".into();
        assert!(station_id(&odd).starts_with("XX-LOC-"), "{}", station_id(&odd));
    }

    #[test]
    fn maidenhead_known_locators() {
        assert_eq!(maidenhead(49.8951, -97.1384), "EN19kv");
        assert_eq!(maidenhead(51.5074, -0.1278), "IO91wm");
        assert_eq!(maidenhead(-33.8688, 151.2093), "QF56od");
        // Clamped edges never panic.
        let _ = maidenhead(90.0, 180.0);
        let _ = maidenhead(-90.0, -180.0);
    }

    #[test]
    fn utc_and_local_clocks() {
        // 2026-12-24T17:12:05Z is 11:12:05 in Winnipeg (CST, UTC-6).
        let unix = DateTime::parse_from_rfc3339("2026-12-24T17:12:05Z").unwrap().timestamp();
        assert_eq!(fmt_utc(unix), "2026-12-24 17:12:05Z");
        assert_eq!(fmt_utc_clock(unix), "17:12:05Z");
        assert_eq!(fmt_local_clock(unix, "America/Winnipeg"), "11:12:05");
        assert_eq!(fmt_local_datetime(unix, "America/Winnipeg"), "2026-12-24 11:12");
        assert_eq!(fmt_local_hhmm(unix, "America/Winnipeg"), "11:12");
        assert_eq!(tz_label("America/Winnipeg", unix), "UTC-6");
        // Unknown time zone falls back to UTC rather than panicking.
        assert_eq!(fmt_local_clock(unix, "Not/AZone"), "17:12:05");
        assert_eq!(tz_label("Not/AZone", unix), "UTC+0");
    }

    #[test]
    fn coordinate_formatting() {
        assert_eq!(fmt_latlon(49.8951, -97.1384), "49.90N 97.14W");
        assert_eq!(fmt_latlon(-33.8688, 151.2093), "33.87S 151.21E");
        assert_eq!(fmt_latlon_compact(49.8951, -97.1384), "49.90,-97.14");
    }

    #[test]
    fn half_hour_offsets() {
        let unix = DateTime::parse_from_rfc3339("2026-12-24T12:00:00Z").unwrap().timestamp();
        assert_eq!(tz_label("Asia/Kolkata", unix), "UTC+5:30");
        assert_eq!(fmt_local_clock(unix, "Asia/Kolkata"), "17:30:00");
    }
}
