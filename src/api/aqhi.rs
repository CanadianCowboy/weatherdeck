//! ECCC AQHI (Air Quality Health Index) observations from GeoMet.
//!
//! Endpoint: https://api.weather.gc.ca/collections/aqhi-observations-realtime/items
//! Free, no key. Only Canadian points have AQHI stations.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{status_error, USER_AGENT};

const AQHI_URL: &str = "https://api.weather.gc.ca/collections/aqhi-observations-realtime/items";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AqhiReading {
    pub value: f64,
    pub station: String,
    /// Observation time, ISO 8601 UTC.
    pub observed: String,
}

/// Pick the newest numeric AQHI observation in a GeoJSON FeatureCollection.
pub fn parse_aqhi(body: &Value) -> Option<AqhiReading> {
    let features = body.get("features")?.as_array()?;
    let mut best: Option<(String, AqhiReading)> = None;
    for f in features {
        let p = f.get("properties")?;
        let Some(value) = p.get("aqhi").and_then(|v| v.as_f64()) else { continue };
        let observed = p
            .get("observation_datetime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let station = p
            .get("location_name_en")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("ECCC station")
            .to_string();
        let reading = AqhiReading { value, station, observed: observed.clone() };
        if best.as_ref().map(|(t, _)| observed > *t).unwrap_or(true) {
            best = Some((observed, reading));
        }
    }
    best.map(|(_, r)| r)
}

/// Fetch the latest AQHI observation near a point. Returns None if no station is close.
pub async fn fetch_aqhi(client: &reqwest::Client, lat: f64, lon: f64) -> Result<Option<AqhiReading>, String> {
    let bbox = format!("{:.3},{:.3},{:.3},{:.3}", lon - 0.8, lat - 0.5, lon + 0.8, lat + 0.5);
    let resp = client
        .get(AQHI_URL)
        .query(&[
            ("f", "json"),
            ("bbox", bbox.as_str()),
            ("limit", "100"),
            ("sortby", "-observation_datetime"),
        ])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await
        .map_err(|e| format!("AQHI request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("ECCC AQHI", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| format!("AQHI decode failed: {e}"))?;
    Ok(parse_aqhi(&body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_latest_observation() {
        let body = serde_json::json!({
            "type": "FeatureCollection",
            "features": [
                {"properties": {"location_name_en": "Winnipeg", "aqhi": 2.1, "observation_datetime": "2026-12-24T18:00:00Z"}},
                {"properties": {"location_name_en": "Winnipeg", "aqhi": 1.75, "observation_datetime": "2026-12-24T19:00:00Z"}},
                {"properties": {"location_name_en": "Empty", "observation_datetime": "2026-12-24T20:00:00Z"}},
                {"properties": {"location_name_en": "Selkirk", "aqhi": 3.0, "observation_datetime": "2026-12-24T17:00:00Z"}}
            ]
        });
        let r = parse_aqhi(&body).expect("reading");
        assert_eq!(r.station, "Winnipeg");
        assert!((r.value - 1.75).abs() < 1e-9);
        assert_eq!(r.observed, "2026-12-24T19:00:00Z");
    }

    #[test]
    fn empty_or_missing_aqhi_returns_none() {
        assert!(parse_aqhi(&serde_json::json!({"features": []})).is_none());
        assert!(parse_aqhi(&serde_json::json!({"features": [{"properties": {"aqhi": null}}]})).is_none());
        assert!(parse_aqhi(&serde_json::json!({})).is_none());
    }
}
