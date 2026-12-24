//! Unit selection and formatting. Data is always fetched in metric units and
//! converted for display. "Auto" picks imperial for the US and metric elsewhere
//! (Canada: °C, km/h, km, mm, cm, hPa).

use crate::config::{UnitsSetting, SavedLocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitSystem {
    Metric,
    Imperial,
}

impl UnitSystem {
    pub fn for_country(country_code: &str) -> Self {
        if country_code.eq_ignore_ascii_case("US") {
            UnitSystem::Imperial
        } else {
            UnitSystem::Metric
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Units {
    pub system: UnitSystem,
}

impl Units {
    pub fn resolve(setting: UnitsSetting, country_code: &str) -> Self {
        let system = match setting {
            UnitsSetting::Auto => UnitSystem::for_country(country_code),
            UnitsSetting::Metric => UnitSystem::Metric,
            UnitsSetting::Imperial => UnitSystem::Imperial,
        };
        Units { system }
    }

    pub fn for_location(setting: UnitsSetting, loc: &SavedLocation) -> Self {
        Units::resolve(setting, &loc.country_code)
    }

    pub fn temp_unit(&self) -> &'static str {
        match self.system {
            UnitSystem::Metric => "°C",
            UnitSystem::Imperial => "°F",
        }
    }

    pub fn wind_unit(&self) -> &'static str {
        match self.system {
            UnitSystem::Metric => "km/h",
            UnitSystem::Imperial => "mph",
        }
    }

    pub fn distance_unit(&self) -> &'static str {
        match self.system {
            UnitSystem::Metric => "km",
            UnitSystem::Imperial => "mi",
        }
    }

    pub fn temp_value(&self, c: f64) -> f64 {
        match self.system {
            UnitSystem::Metric => c,
            UnitSystem::Imperial => c * 9.0 / 5.0 + 32.0,
        }
    }

    pub fn wind_value(&self, kmh: f64) -> f64 {
        match self.system {
            UnitSystem::Metric => kmh,
            UnitSystem::Imperial => kmh / 1.609_344,
        }
    }

    /// "-12°C"
    pub fn fmt_temp(&self, c: f64) -> String {
        format!("{:.0}{}", self.temp_value(c), self.temp_unit())
    }

    /// "-12°" (unit shown in the header instead)
    pub fn fmt_temp_short(&self, c: f64) -> String {
        format!("{:.0}°", self.temp_value(c))
    }

    /// "19 km/h"
    pub fn fmt_wind(&self, kmh: f64) -> String {
        format!("{:.0} {}", self.wind_value(kmh), self.wind_unit())
    }

    /// Distance. Uses metres below 1 km in metric.
    pub fn fmt_distance(&self, km: f64) -> String {
        match self.system {
            UnitSystem::Metric => {
                if km < 1.0 {
                    format!("{:.0} m", (km * 1000.0).max(0.0))
                } else if km < 10.0 {
                    format!("{:.1} km", km)
                } else {
                    format!("{:.0} km", km)
                }
            }
            UnitSystem::Imperial => {
                let mi = km / 1.609_344;
                if mi < 10.0 {
                    format!("{:.1} mi", mi)
                } else {
                    format!("{:.0} mi", mi)
                }
            }
        }
    }

    /// Rain amount. Metric: mm; imperial: inches.
    pub fn fmt_precip(&self, mm: f64) -> String {
        match self.system {
            UnitSystem::Metric => {
                if mm > 0.0 && mm < 0.1 {
                    format!("{:.2} mm", mm)
                } else {
                    format!("{:.1} mm", mm)
                }
            }
            UnitSystem::Imperial => format!("{:.2} in", mm / 25.4),
        }
    }

    /// Snow amount. Metric: cm; imperial: inches.
    pub fn fmt_snow(&self, cm: f64) -> String {
        match self.system {
            UnitSystem::Metric => format!("{:.1} cm", cm),
            UnitSystem::Imperial => format!("{:.1} in", cm / 2.54),
        }
    }

    pub fn fmt_pressure(&self, hpa: f64) -> String {
        match self.system {
            UnitSystem::Metric => format!("{:.0} hPa", hpa),
            UnitSystem::Imperial => format!("{:.2} inHg", hpa * 0.029_53),
        }
    }

    /// Visibility given in metres.
    pub fn fmt_visibility(&self, meters: f64) -> String {
        match self.system {
            UnitSystem::Metric => {
                if meters < 1000.0 {
                    format!("{:.0} m", meters)
                } else {
                    format!("{:.0} km", meters / 1000.0)
                }
            }
            UnitSystem::Imperial => format!("{:.0} mi", meters / 1609.344),
        }
    }
}

/// Compass point for a wind direction in degrees (meteorological: direction the wind comes FROM).
pub fn compass(deg: f64) -> &'static str {
    const NAMES: [&str; 16] = [
        "N", "NNE", "NE", "ENE", "E", "ESE", "SE", "SSE", "S", "SSW", "SW", "WSW", "W", "WNW",
        "NW", "NNW",
    ];
    let idx = ((deg.rem_euclid(360.0) + 11.25) / 22.5).floor() as usize % 16;
    NAMES[idx]
}

/// Longer compass word for narrative text ("northwest").
pub fn compass_word(deg: f64) -> &'static str {
    const NAMES: [&str; 8] = [
        "north", "northeast", "east", "southeast", "south", "southwest", "west", "northwest",
    ];
    let idx = ((deg.rem_euclid(360.0) + 22.5) / 45.0).floor() as usize % 8;
    NAMES[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_units_by_country() {
        assert_eq!(Units::resolve(UnitsSetting::Auto, "CA").system, UnitSystem::Metric);
        assert_eq!(Units::resolve(UnitsSetting::Auto, "US").system, UnitSystem::Imperial);
        assert_eq!(Units::resolve(UnitsSetting::Auto, "GB").system, UnitSystem::Metric);
        assert_eq!(Units::resolve(UnitsSetting::Imperial, "CA").system, UnitSystem::Imperial);
        assert_eq!(Units::resolve(UnitsSetting::Metric, "US").system, UnitSystem::Metric);
    }

    #[test]
    fn metric_formatting() {
        let u = Units { system: UnitSystem::Metric };
        assert_eq!(u.fmt_temp(-12.3), "-12°C");
        assert_eq!(u.fmt_wind(19.1), "19 km/h");
        assert_eq!(u.fmt_precip(2.44), "2.4 mm");
        assert_eq!(u.fmt_snow(3.0), "3.0 cm");
        assert_eq!(u.fmt_pressure(1004.5), "1004 hPa");
        assert_eq!(u.fmt_distance(12.0), "12 km");
        assert_eq!(u.fmt_distance(0.4), "400 m");
        assert_eq!(u.fmt_visibility(1000.0), "1 km");
    }

    #[test]
    fn imperial_formatting() {
        let u = Units { system: UnitSystem::Imperial };
        assert_eq!(u.fmt_temp(0.0), "32°F");
        assert_eq!(u.fmt_temp(-40.0), "-40°F");
        assert_eq!(u.fmt_wind(16.09344), "10 mph");
        assert_eq!(u.fmt_precip(25.4), "1.00 in");
        assert_eq!(u.fmt_snow(2.54), "1.0 in");
        assert_eq!(u.fmt_pressure(1013.25), "29.92 inHg");
        assert_eq!(u.fmt_distance(16.09344), "10 mi");
    }

    #[test]
    fn compass_points() {
        assert_eq!(compass(0.0), "N");
        assert_eq!(compass(360.0), "N");
        assert_eq!(compass(324.0), "NW");
        assert_eq!(compass(135.0), "SE");
        assert_eq!(compass_word(324.0), "northwest");
        assert_eq!(compass_word(0.0), "north");
    }
}
