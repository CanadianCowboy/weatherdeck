//! WMO weather interpretation codes used by Open-Meteo.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrecipKind {
    None,
    Rain,
    Snow,
    Freezing,
    Mixed,
}

/// Plain-language description of a WMO weather code.
pub fn describe(code: i64) -> &'static str {
    match code {
        0 => "Clear sky",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 => "Fog",
        48 => "Depositing rime fog",
        51 => "Light drizzle",
        53 => "Moderate drizzle",
        55 => "Dense drizzle",
        56 => "Light freezing drizzle",
        57 => "Dense freezing drizzle",
        61 => "Slight rain",
        63 => "Moderate rain",
        65 => "Heavy rain",
        66 => "Light freezing rain",
        67 => "Heavy freezing rain",
        71 => "Slight snow",
        73 => "Moderate snow",
        75 => "Heavy snow",
        77 => "Snow grains",
        80 => "Slight rain showers",
        81 => "Moderate rain showers",
        82 => "Violent rain showers",
        85 => "Slight snow showers",
        86 => "Heavy snow showers",
        95 => "Thunderstorm",
        96 => "Thunderstorm with slight hail",
        99 => "Thunderstorm with heavy hail",
        _ => "Unknown",
    }
}

/// Short single-width glyph that fits in one terminal cell.
pub fn glyph(code: i64, is_day: bool) -> &'static str {
    match code {
        0 => {
            if is_day {
                "○"
            } else {
                "☾"
            }
        }
        1 | 2 => "◐",
        3 => "☁",
        45 | 48 => "≡",
        51 | 53 | 55 | 56 | 57 => "∴",
        61 | 63 | 65 | 66 | 67 | 80 | 81 | 82 => "☂",
        71 | 73 | 75 | 77 | 85 | 86 => "❄",
        95 | 96 | 99 => "⚡",
        _ => "·",
    }
}

pub fn is_thunder(code: i64) -> bool {
    matches!(code, 95 | 96 | 99)
}

pub fn is_freezing(code: i64) -> bool {
    matches!(code, 56 | 57 | 66 | 67)
}

pub fn is_fog(code: i64) -> bool {
    matches!(code, 45 | 48)
}

/// Rough precipitation type implied by the code (used when the code is the only signal).
pub fn precip_kind(code: i64) -> PrecipKind {
    match code {
        51 | 53 | 55 | 61..=65 | 80..=82 => PrecipKind::Rain,
        71..=77 | 85 | 86 => PrecipKind::Snow,
        56 | 57 | 66 | 67 => PrecipKind::Freezing,
        95 | 96 | 99 => PrecipKind::Mixed,
        _ => PrecipKind::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_documented_code_has_text_and_glyph() {
        for code in [
            0, 1, 2, 3, 45, 48, 51, 53, 55, 56, 57, 61, 63, 65, 66, 67, 71, 73, 75, 77, 80, 81,
            82, 85, 86, 95, 96, 99,
        ] {
            assert_ne!(describe(code), "Unknown", "code {code}");
            assert!(!glyph(code, true).is_empty());
        }
    }

    #[test]
    fn classifies_special_codes() {
        assert!(is_thunder(95));
        assert!(is_freezing(67));
        assert!(is_fog(48));
        assert_eq!(precip_kind(75), PrecipKind::Snow);
        assert_eq!(precip_kind(82), PrecipKind::Rain);
        assert_eq!(precip_kind(0), PrecipKind::None);
    }
}
