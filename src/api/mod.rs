//! Network clients for the free, key-less public sources.
//!
//! * Open-Meteo (`api.open-meteo.com`, `geocoding-api.open-meteo.com`) - forecast and geocoding.
//! * NWS (`api.weather.gov`) - alerts for US points.
//! * ECCC GeoMet (`api.weather.gc.ca`) - alerts for Canadian points.
//! * RainViewer (`api.rainviewer.com`) - radar frame index and PNG tiles.

pub mod alerts;
pub mod aqhi;
pub mod open_meteo;
pub mod rainviewer;

use std::time::Duration;

pub const USER_AGENT: &str = concat!(
    "weather-tui/",
    env!("CARGO_PKG_VERSION"),
    " (terminal weather app; https://github.com/local/weather-tui)"
);

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
        .expect("failed to build HTTP client")
}

/// Turn a non-success HTTP response into a short readable error.
pub fn status_error(source: &str, status: reqwest::StatusCode) -> String {
    format!("{source} returned HTTP {}", status.as_u16())
}

pub fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}
