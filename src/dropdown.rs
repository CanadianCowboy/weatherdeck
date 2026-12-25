//! Dropdown menus: one place that defines the controls, their entries, the
//! current value and the key that opens each picker.

use crate::config::{AnimSpeed, Config, MapSetting, RadarProduct, ThemeSetting, UnitsSetting};
use crate::radar::{RadarView, GRID_COLS};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropdownKind {
    Station,
    Units,
    Map,
    Product,
    Range,
    Speed,
    Theme,
    Interval,
}

impl DropdownKind {
    /// Order of the controls strip (left to right).
    pub const ALL: [DropdownKind; 8] = [
        DropdownKind::Station,
        DropdownKind::Units,
        DropdownKind::Map,
        DropdownKind::Product,
        DropdownKind::Range,
        DropdownKind::Speed,
        DropdownKind::Interval,
        DropdownKind::Theme,
    ];

    pub fn title(self) -> &'static str {
        match self {
            DropdownKind::Station => "SAVED LOCATIONS",
            DropdownKind::Units => "UNITS",
            DropdownKind::Map => "MAP UNDERLAY",
            DropdownKind::Product => "RADAR LAYER",
            DropdownKind::Range => "RADAR RANGE",
            DropdownKind::Speed => "ANIMATION SPEED",
            DropdownKind::Theme => "THEME",
            DropdownKind::Interval => "AUTO REFRESH",
        }
    }

    /// Short name used on the controls strip.
    pub fn control_name(self) -> &'static str {
        match self {
            DropdownKind::Station => "LOC",
            DropdownKind::Units => "UNITS",
            DropdownKind::Map => "MAP",
            DropdownKind::Product => "LAYER",
            DropdownKind::Range => "RANGE",
            DropdownKind::Speed => "SPEED",
            DropdownKind::Theme => "THEME",
            DropdownKind::Interval => "REFRESH",
        }
    }

    /// Keyboard shortcut that opens this dropdown.
    pub fn key(self) -> char {
        match self {
            DropdownKind::Station => 's',
            DropdownKind::Units => 'u',
            DropdownKind::Map => 'm',
            DropdownKind::Product => 'y',
            DropdownKind::Range => 'g',
            DropdownKind::Speed => 'f',
            DropdownKind::Theme => 'e',
            DropdownKind::Interval => 'i',
        }
    }

    pub fn for_key(c: char) -> Option<DropdownKind> {
        DropdownKind::ALL.into_iter().find(|k| k.key() == c)
    }

    /// Current value shown on the controls strip.
    pub fn value(self, cfg: &Config, active_name: &str, view: &RadarView) -> String {
        match self {
            DropdownKind::Station => short_upper(active_name, 14),
            DropdownKind::Units => match cfg.units {
                UnitsSetting::Auto => "AUTO".into(),
                UnitsSetting::Metric => "°C".into(),
                UnitsSetting::Imperial => "°F".into(),
            },
            DropdownKind::Map => cfg.map.label().into(),
            DropdownKind::Product => cfg.radar_product.label().into(),
            DropdownKind::Range => format!("{:.0}KM", view.width_km(GRID_COLS)),
            DropdownKind::Speed => cfg.anim_speed.label().into(),
            DropdownKind::Theme => match cfg.theme {
                ThemeSetting::Amber => "AMBER".into(),
                ThemeSetting::Green => "GREEN".into(),
            },
            DropdownKind::Interval => refresh_label(cfg.refresh_secs),
        }
    }
}

/// An open dropdown anchored under its control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropdown {
    pub kind: DropdownKind,
    pub selected: usize,
    /// Screen position of the control that opened it.
    pub x: u16,
    pub y: u16,
}

/// One entry in a dropdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub hint: String,
    pub checked: bool,
}

pub const UNITS: [UnitsSetting; 3] = [UnitsSetting::Metric, UnitsSetting::Imperial, UnitsSetting::Auto];
pub const THEMES: [ThemeSetting; 2] = [ThemeSetting::Amber, ThemeSetting::Green];
pub const MAPS: [MapSetting; 4] = [MapSetting::Off, MapSetting::Coast, MapSetting::Borders, MapSetting::Full];
pub const PRODUCTS: [RadarProduct; 3] = [RadarProduct::Composite, RadarProduct::Rain, RadarProduct::Snow];
pub const SPEEDS: [AnimSpeed; 3] = [AnimSpeed::Slow, AnimSpeed::Normal, AnimSpeed::Fast];
/// Zoom levels offered by the radar range picker (0 = widest, 5 = closest).
pub const RANGE_ZOOMS: [u8; 6] = [0, 1, 2, 3, 4, 5];
/// Auto refresh choices in seconds.
pub const REFRESH_SECS: [u64; 7] = [60, 120, 300, 600, 900, 1800, 3600];

pub fn refresh_label(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}H", secs / 3600)
    } else {
        format!("{}M", (secs / 60).max(1))
    }
}

pub fn refresh_at(i: usize) -> u64 {
    REFRESH_SECS.get(i).copied().unwrap_or(600)
}

pub fn unit_at(i: usize) -> UnitsSetting {
    UNITS.get(i).copied().unwrap_or(UnitsSetting::Metric)
}
pub fn theme_at(i: usize) -> ThemeSetting {
    THEMES.get(i).copied().unwrap_or(ThemeSetting::Amber)
}
pub fn map_at(i: usize) -> MapSetting {
    MAPS.get(i).copied().unwrap_or(MapSetting::Full)
}
pub fn product_at(i: usize) -> RadarProduct {
    PRODUCTS.get(i).copied().unwrap_or(RadarProduct::Composite)
}
pub fn speed_at(i: usize) -> AnimSpeed {
    SPEEDS.get(i).copied().unwrap_or(AnimSpeed::Normal)
}
pub fn range_zoom_at(i: usize) -> u8 {
    RANGE_ZOOMS.get(i).copied().unwrap_or(2)
}

fn short_upper(s: &str, max: usize) -> String {
    let up = s.to_uppercase();
    if up.chars().count() <= max {
        up
    } else {
        up.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn item(label: String, hint: &str, checked: bool) -> Item {
    Item { label, hint: hint.to_string(), checked }
}

fn range_item(zoom: u8, checked: bool) -> Item {
    let view = RadarView::new(0.0, 0.0, zoom);
    Item {
        label: format!("{} · {}", view.span_label(GRID_COLS), range_km_short(zoom)),
        hint: format!("Z{zoom} · {:.2} km per cell", view.cell_km()),
        checked,
    }
}

fn range_km_short(zoom: u8) -> String {
    let view = RadarView::new(0.0, 0.0, zoom);
    format!("{:.0} km", view.width_km(GRID_COLS))
}

/// Entries of a dropdown for the current app state.
pub fn items(kind: DropdownKind, cfg: &Config, active: usize, view: &RadarView) -> Vec<Item> {
    match kind {
        DropdownKind::Station => {
            let mut out: Vec<Item> = cfg
                .locations
                .iter()
                .enumerate()
                .map(|(i, loc)| {
                    let label = format!("{}{}", if loc.home { "★ " } else { "" }, loc.label());
                    item(label, &crate::tactical::station_id(loc), i == active)
                })
                .collect();
            out.push(item("＋ Add location…".into(), "search a place", false));
            out.push(item("◎ Detect location (auto)".into(), "IP lookup + timezone", false));
            out
        }
        DropdownKind::Units => vec![
            item("Metric".into(), "°C · km/h · mm · km", cfg.units == UnitsSetting::Metric),
            item("Imperial".into(), "°F · mph · in · mi", cfg.units == UnitsSetting::Imperial),
            item("Auto (by station country)".into(), "follows the station", cfg.units == UnitsSetting::Auto),
        ],
        DropdownKind::Map => vec![
            item("OFF".into(), "echo only", cfg.map == MapSetting::Off),
            item("COAST".into(), "coast + lakes", cfg.map == MapSetting::Coast),
            item("BORDERS".into(), "+ country / state lines", cfg.map == MapSetting::Borders),
            item("FULL".into(), "+ major cities and labels", cfg.map == MapSetting::Full),
        ],
        DropdownKind::Product => vec![
            item("COMPOSITE".into(), "rain + snow", cfg.radar_product == RadarProduct::Composite),
            item("RAIN".into(), "rain echo only", cfg.radar_product == RadarProduct::Rain),
            item("SNOW".into(), "snow echo only", cfg.radar_product == RadarProduct::Snow),
        ],
        DropdownKind::Range => RANGE_ZOOMS
            .iter()
            .map(|&z| range_item(z, view.zoom == z))
            .collect(),
        DropdownKind::Speed => vec![
            item("SLOW".into(), "1.0 s per frame", cfg.anim_speed == AnimSpeed::Slow),
            item("NORMAL".into(), "0.45 s per frame", cfg.anim_speed == AnimSpeed::Normal),
            item("FAST".into(), "0.22 s per frame", cfg.anim_speed == AnimSpeed::Fast),
        ],
        DropdownKind::Theme => vec![
            item("AMBER".into(), "amber phosphor console", cfg.theme == ThemeSetting::Amber),
            item("GREEN".into(), "green phosphor console", cfg.theme == ThemeSetting::Green),
        ],
        DropdownKind::Interval => REFRESH_SECS
            .iter()
            .map(|&s| item(refresh_label(s), "auto refresh", cfg.refresh_secs == s))
            .collect(),
    }
}

/// Index of the currently active entry in a dropdown.
pub fn current_index(kind: DropdownKind, cfg: &Config, active: usize, view: &RadarView) -> usize {
    match kind {
        DropdownKind::Range => RANGE_ZOOMS.iter().position(|&z| z == view.zoom).unwrap_or(0),
        DropdownKind::Station => active.min(cfg.locations.len().saturating_sub(1)),
        DropdownKind::Interval => REFRESH_SECS.iter().position(|&s| s == cfg.refresh_secs).unwrap_or(3),
        _ => items(kind, cfg, active, view).iter().position(|i| i.checked).unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        let mut c = Config::default();
        c.locations = vec![crate::config::SavedLocation {
            name: "Winnipeg".into(),
            region: "Manitoba".into(),
            country: "Canada".into(),
            country_code: "CA".into(),
            latitude: 49.88,
            longitude: -97.15,
            timezone: "America/Winnipeg".into(),
            home: true,
        }];
        c
    }

    #[test]
    fn keys_and_controls_cover_all_kinds() {
        for k in DropdownKind::ALL {
            assert_eq!(DropdownKind::for_key(k.key()), Some(k), "key for {k:?}");
            assert!(!k.title().is_empty());
            assert!(!k.control_name().is_empty());
        }
        assert_eq!(DropdownKind::for_key('z'), None);
        assert_eq!(DropdownKind::for_key('i'), Some(DropdownKind::Interval));
        assert_eq!(refresh_at(0), 60);
        assert_eq!(refresh_label(600), "10M");
        assert_eq!(refresh_label(3600), "1H");
        let c = cfg();
        let view = RadarView::new(49.88, -97.15, 2);
        assert_eq!(DropdownKind::Interval.value(&c, "Winnipeg", &view), "10M");
        assert_eq!(items(DropdownKind::Interval, &c, 0, &view).len(), REFRESH_SECS.len());
    }

    #[test]
    fn entries_reflect_config_and_current_values() {
        let mut c = cfg();
        let view = RadarView::new(49.88, -97.15, 2);
        assert_eq!(DropdownKind::Map.value(&c, "Winnipeg", &view), "FULL");
        assert_eq!(DropdownKind::Range.value(&c, "Winnipeg", &view), "240KM");
        assert_eq!(DropdownKind::Theme.value(&c, "Winnipeg", &view), "AMBER");
        assert_eq!(current_index(DropdownKind::Map, &c, 0, &view), 3);
        assert_eq!(current_index(DropdownKind::Range, &c, 0, &view), 2);

        c.units = UnitsSetting::Imperial;
        c.theme = ThemeSetting::Green;
        c.map = MapSetting::Coast;
        c.radar_product = RadarProduct::Snow;
        c.anim_speed = AnimSpeed::Fast;
        assert_eq!(current_index(DropdownKind::Units, &c, 0, &view), 1);
        assert_eq!(current_index(DropdownKind::Theme, &c, 0, &view), 1);
        assert_eq!(current_index(DropdownKind::Map, &c, 0, &view), 1);
        assert_eq!(current_index(DropdownKind::Product, &c, 0, &view), 2);
        assert_eq!(current_index(DropdownKind::Speed, &c, 0, &view), 2);
        assert_eq!(DropdownKind::Units.value(&c, "Winnipeg", &view), "°F");
        assert_eq!(unit_at(1), UnitsSetting::Imperial);
        assert_eq!(speed_at(2), AnimSpeed::Fast);
        assert_eq!(map_at(2), MapSetting::Borders);
        assert_eq!(product_at(1), RadarProduct::Rain);
        assert_eq!(theme_at(1), ThemeSetting::Green);
        assert_eq!(range_zoom_at(5), 5);
    }

    #[test]
    fn station_entries_list_locations_then_add_and_detect() {
        let c = cfg();
        let view = RadarView::new(49.88, -97.15, 2);
        let items = items(DropdownKind::Station, &c, 0, &view);
        assert_eq!(items.len(), 3);
        assert!(items[0].label.starts_with("★ Winnipeg"));
        assert!(items[0].checked);
        assert!(items[1].label.contains("Add location"));
        assert!(items[2].label.contains("Detect location"));
        assert_eq!(current_index(DropdownKind::Station, &c, 0, &view), 0);
    }

    #[test]
    fn range_entries_go_from_widest_to_closest() {
        let c = cfg();
        let view = RadarView::new(0.0, 0.0, 0);
        let items = items(DropdownKind::Range, &c, 0, &view);
        assert_eq!(items.len(), RANGE_ZOOMS.len());
        assert!(items[0].label.starts_with("960 km"));
        assert!(items[0].checked);
        assert!(items.last().unwrap().label.starts_with("30 km"));
    }
}
