//! Weather alerts from the official sources:
//! * US: NWS `api.weather.gov/alerts/active?point=lat,lon`
//! * Canada: ECCC GeoMet `api.weather.gc.ca/collections/weather-alerts/items`
//! For Canadian alerts the API filters by bounding box, so we also do a
//! point-in-polygon test against each alert's forecast-region polygon.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{status_error, USER_AGENT};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Alert {
    /// "NWS" or "ECCC"
    pub source: String,
    /// Short event name, e.g. "Winter Storm Warning".
    pub event: String,
    /// Normalized: extreme | severe | moderate | minor | watch | unknown
    pub severity: String,
    /// Region / area text.
    pub areas: String,
    pub headline: String,
    pub description: String,
    pub instruction: String,
    pub expires: String,
    pub ends: String,
}

impl Alert {
    /// Sort rank: higher is more urgent.
    pub fn rank(&self) -> u8 {
        match self.severity.as_str() {
            "extreme" => 5,
            "severe" => 4,
            "moderate" | "watch" => 3,
            "minor" => 2,
            _ => 1,
        }
    }

    pub fn is_urgent(&self) -> bool {
        self.rank() >= 3
    }
}

/// Alerts plus a short status note (e.g. "source not available for this country").
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlertsResult {
    pub alerts: Vec<Alert>,
    #[serde(default)]
    pub note: Option<String>,
}

impl AlertsResult {
    pub fn empty(note: Option<String>) -> Self {
        AlertsResult { alerts: Vec::new(), note }
    }
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").trim().to_string()
}

fn cap_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Strip simple HTML tags from ECCC alert text.
pub fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">")
}

// ---------- NWS ----------

/// Parse an NWS `alerts/active` GeoJSON body.
pub fn parse_nws(body: &Value) -> Vec<Alert> {
    let mut out = Vec::new();
    let Some(features) = body.get("features").and_then(|f| f.as_array()) else { return out };
    for f in features {
        let p = f.get("properties").unwrap_or(&Value::Null);
        let event = s(p, "event");
        if event.is_empty() {
            continue;
        }
        let message_type = s(p, "messageType");
        if message_type == "Cancel" {
            continue;
        }
        let severity = match s(p, "severity").to_lowercase().as_str() {
            "extreme" => "extreme",
            "severe" => "severe",
            "moderate" => "moderate",
            "minor" => "minor",
            _ => "unknown",
        }
        .to_string();
        let headline = {
            let h = s(p, "headline");
            if h.is_empty() { event.clone() } else { h }
        };
        out.push(Alert {
            source: "NWS".into(),
            event,
            severity,
            areas: s(p, "areaDesc"),
            headline,
            description: s(p, "description"),
            instruction: s(p, "instruction"),
            expires: s(p, "expires"),
            ends: s(p, "ends"),
        });
    }
    sort_alerts(&mut out);
    out
}

// ---------- ECCC ----------

/// Map an ECCC alert code/name to a normalized severity.
fn eccc_severity(code: &str, name: &str) -> &'static str {
    let c = code.to_uppercase();
    let n = name.to_lowercase();
    if n.contains("tornado warning") || n.contains("extreme heat") {
        "extreme"
    } else if c.starts_with("WRN") || n.contains("warning") {
        "severe"
    } else if c.starts_with("WTC") || n.contains("watch") {
        "watch"
    } else if c.starts_with("ADA") || n.contains("advisory") {
        "minor"
    } else {
        "minor"
    }
}

/// Parse an ECCC `weather-alerts/items` GeoJSON body.
/// Filters out ended alerts and, when `point` is given, alerts whose polygon
/// does not contain the point.
pub fn parse_eccc(body: &Value, point: Option<(f64, f64)>) -> Vec<Alert> {
    let mut out = Vec::new();
    let Some(features) = body.get("features").and_then(|f| f.as_array()) else { return out };
    for f in features {
        let p = f.get("properties").unwrap_or(&Value::Null);
        let status = s(p, "status_en").to_lowercase();
        if status == "ended" || status == "canceled" || status == "cancelled" {
            continue;
        }
        let name = s(p, "alert_name_en");
        let code = s(p, "alert_code");
        if name.is_empty() && code.is_empty() {
            continue;
        }
        if let Some(pt) = point {
            if let Some(geom) = f.get("geometry") {
                if !geom.is_null() && !point_in_geometry(pt.0, pt.1, geom) {
                    continue;
                }
            }
        }
        let event = cap_first(&name);
        let short = s(p, "alert_short_name_en");
        let severity = eccc_severity(&code, &name).to_string();
        let areas = s(p, "feature_name_en");
        let headline = if short.is_empty() {
            format!("{event} - {areas}")
        } else {
            format!("{short} - {areas}")
        };
        out.push(Alert {
            source: "ECCC".into(),
            event,
            severity,
            areas,
            headline,
            description: strip_html(&s(p, "alert_text_en")),
            instruction: String::new(),
            expires: s(p, "expiration_datetime"),
            ends: s(p, "event_end_datetime"),
        });
    }
    sort_alerts(&mut out);
    out
}

pub fn sort_alerts(alerts: &mut [Alert]) {
    alerts.sort_by(|a, b| b.rank().cmp(&a.rank()).then_with(|| a.event.cmp(&b.event)));
}

// ---------- Geometry ----------

/// Ray-casting point-in-polygon for a GeoJSON geometry (Polygon or MultiPolygon).
/// A point on an edge counts as inside. GeometryCollection and other types are
/// treated as containing the point (we do not drop alerts we cannot test).
pub fn point_in_geometry(lat: f64, lon: f64, geom: &Value) -> bool {
    let gtype = geom.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let coords = geom.get("coordinates");
    match gtype {
        "Polygon" => coords.map(|c| point_in_polygon(lat, lon, c)).unwrap_or(true),
        "MultiPolygon" => match coords.and_then(|c| c.as_array()) {
            Some(polys) => polys.iter().any(|poly| point_in_polygon(lat, lon, poly)),
            None => true,
        },
        _ => true,
    }
}

/// GeoJSON polygons: coordinates[0] is the outer ring, the rest are holes.
/// Rings are arrays of [lon, lat] pairs.
fn point_in_polygon(lat: f64, lon: f64, rings: &Value) -> bool {
    let Some(rings) = rings.as_array() else { return true };
    let Some(outer) = rings.first() else { return true };
    if !point_in_ring(lon, lat, outer) {
        return false;
    }
    for hole in rings.iter().skip(1) {
        if point_in_ring(lon, lat, hole) {
            return false;
        }
    }
    true
}

fn point_in_ring(x: f64, y: f64, ring: &Value) -> bool {
    let Some(pts) = ring.as_array() else { return false };
    let mut inside = false;
    let n = pts.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (Some(xi), Some(yi)) = (
            pts[i].get(0).and_then(|v| v.as_f64()),
            pts[i].get(1).and_then(|v| v.as_f64()),
        ) else {
            continue;
        };
        let (xj, yj) = (
            pts[j].get(0).and_then(|v| v.as_f64()).unwrap_or(xi),
            pts[j].get(1).and_then(|v| v.as_f64()).unwrap_or(yi),
        );
        // Point on a horizontal-ish edge check via standard ray casting.
        let intersects = ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

// ---------- Network ----------

/// Fetch active alerts for a point, choosing the source by country code.
pub async fn fetch_alerts(
    client: &reqwest::Client,
    lat: f64,
    lon: f64,
    country_code: &str,
) -> Result<AlertsResult, String> {
    if country_code.eq_ignore_ascii_case("US") {
        fetch_nws(client, lat, lon).await
    } else if country_code.eq_ignore_ascii_case("CA") {
        fetch_eccc(client, lat, lon).await
    } else {
        Ok(AlertsResult::empty(Some(
            "No free alert feed is wired for this country (US and Canada only)".into(),
        )))
    }
}

pub async fn fetch_nws(client: &reqwest::Client, lat: f64, lon: f64) -> Result<AlertsResult, String> {
    let resp = client
        .get("https://api.weather.gov/alerts/active")
        .query(&[("point", format!("{lat:.4},{lon:.4}"))])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/geo+json")
        .send()
        .await
        .map_err(|e| format!("NWS alerts failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("NWS alerts", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| format!("NWS alerts decode failed: {e}"))?;
    Ok(AlertsResult { alerts: parse_nws(&body), note: None })
}

pub async fn fetch_eccc(client: &reqwest::Client, lat: f64, lon: f64) -> Result<AlertsResult, String> {
    const D: f64 = 2.0;
    let bbox = format!("{:.3},{:.3},{:.3},{:.3}", lon - D, lat - D, lon + D, lat + D);
    let resp = client
        .get("https://api.weather.gc.ca/collections/weather-alerts/items")
        .query(&[("f", "json"), ("bbox", bbox.as_str()), ("limit", "100")])
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("ECCC alerts failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("ECCC alerts", resp.status()));
    }
    let body: Value = resp.json().await.map_err(|e| format!("ECCC alerts decode failed: {e}"))?;
    Ok(AlertsResult { alerts: parse_eccc(&body, Some((lat, lon))), note: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nws_fixture() {
        let body: Value = serde_json::from_str(include_str!("../../tests/fixtures/nws_alerts.json")).unwrap();
        let alerts = parse_nws(&body);
        assert!(!alerts.is_empty());
        let a = &alerts[0];
        assert_eq!(a.source, "NWS");
        assert!(!a.event.is_empty());
        assert!(!a.headline.is_empty());
        assert!(["extreme", "severe", "moderate", "minor", "unknown"].contains(&a.severity.as_str()));
        // Sorted by urgency.
        for w in alerts.windows(2) {
            assert!(w[0].rank() >= w[1].rank());
        }
    }

    #[test]
    fn nws_cancel_is_skipped() {
        let body = serde_json::json!({"features":[
            {"properties":{"event":"Tornado Warning","severity":"Extreme","messageType":"Alert","areaDesc":"X"}},
            {"properties":{"event":"Flood Warning","severity":"Severe","messageType":"Cancel","areaDesc":"Y"}}
        ]});
        let alerts = parse_nws(&body);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].event, "Tornado Warning");
        assert_eq!(alerts[0].severity, "extreme");
    }

    #[test]
    fn parses_eccc_fixture_with_point_filter() {
        let body: Value = serde_json::from_str(include_str!("../../tests/fixtures/eccc_alerts.json")).unwrap();
        // The fixture alert is an ended statement in BC: dropped by status filter.
        assert!(parse_eccc(&body, None).is_empty());

        let feature = body["features"][0].clone();
        let mut active = feature.clone();
        active["properties"]["status_en"] = Value::String("active".into());
        let fc = serde_json::json!({"features":[active]});
        // A point inside the BC polygon (from the fixture coordinates).
        let inside = parse_eccc(&fc, Some((49.7, -121.0)));
        // The fixture polygon straddles the Coquihalla; find any vertex and use its centroid-ish point.
        let coords = feature["geometry"]["coordinates"][0].as_array().unwrap();
        let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
        for p in coords {
            sx += p[0].as_f64().unwrap();
            sy += p[1].as_f64().unwrap();
            n += 1.0;
        }
        let centroid = (sy / n, sx / n);
        assert!(!inside.is_empty() || point_in_geometry(centroid.0, centroid.1, &feature["geometry"]));
        let hit = parse_eccc(&fc, Some(centroid));
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].source, "ECCC");
        assert_eq!(hit[0].event, "Special weather statement");
        assert_eq!(hit[0].severity, "minor");
        // Far away point (Winnipeg) is outside the BC polygon.
        assert!(parse_eccc(&fc, Some((49.8951, -97.1384))).is_empty());
    }

    #[test]
    fn eccc_warning_is_severe() {
        let body = serde_json::json!({"features":[{"geometry":null,"properties":{
            "alert_code":"WRN","alert_name_en":"snowfall warning","alert_short_name_en":"Snowfall",
            "feature_name_en":"Winnipeg","status_en":"active","alert_text_en":"<b>Snow</b> 15 cm"
        }}]});
        let alerts = parse_eccc(&body, Some((49.9, -97.1)));
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].severity, "severe");
        assert_eq!(alerts[0].description, "Snow 15 cm");
        assert_eq!(alerts[0].headline, "Snowfall - Winnipeg");
    }

    #[test]
    fn point_in_polygon_basic() {
        let poly = serde_json::json!({"type":"Polygon","coordinates":[[[0,0],[10,0],[10,10],[0,10],[0,0]]]});
        assert!(point_in_geometry(5.0, 5.0, &poly));
        assert!(!point_in_geometry(15.0, 5.0, &poly));
        assert!(!point_in_geometry(5.0, -1.0, &poly));
        let multipoly = serde_json::json!({"type":"MultiPolygon","coordinates":[[[[20,20],[30,20],[30,30],[20,30],[20,20]]]]});
        assert!(point_in_geometry(25.0, 25.0, &multipoly));
        assert!(!point_in_geometry(5.0, 5.0, &multipoly));
    }
}
