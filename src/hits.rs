//! Hit map: rectangles drawn by the UI mapped to what the mouse is over.
//! Entries added later win, so overlays (menus, popups) always beat panels.

use ratatui::layout::{Position, Rect};

use crate::app::Tab;
use crate::dropdown::DropdownKind;

/// Logical panel identity used for right-click context menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    Header,
    Banner,
    Current,
    Hourly,
    Daily,
    AlertsStrip,
    Intel,
    Sources,
    RadarScope,
    RadarInfo,
    Briefing,
    CrossCheck,
    AlertsList,
    AlertDetail,
    Help,
    Status,
    Locations,
    PointPopup,
    Watch,
    Outlook,
    RadarTimeline,
    General,
}

/// What sits under the mouse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitTarget {
    Tab(Tab),
    /// A cell of the radar grid (absolute grid column and row).
    RadarCell { col: usize, row: usize },
    /// Hourly forecast row (index into the 24-hour list).
    Hour(usize),
    /// Daily forecast row.
    Day(usize),
    /// Alert entry.
    AlertRow(usize),
    /// Watch rule row in the personal watch overlay.
    WatchRow(usize),
    /// Radar timeline frame tick.
    RadarFrame(usize),
    /// Location list row.
    LocationRow(usize),
    /// Panel background (right-click menu).
    Panel(PanelKind),
    /// Context menu item.
    MenuItem(usize),
    /// Point forecast popup box.
    PointPopup,
    /// A dropdown control on the controls strip.
    Dropdown(DropdownKind),
    /// An entry of an open dropdown.
    DropdownItem(DropdownKind, usize),
}

/// Geometry of the radar grid window shown on screen (the 96x26 grid is
/// cropped to the panel, centred on the view centre).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RadarGeom {
    /// Screen rectangle of the first visible grid cell.
    pub x: u16,
    pub y: u16,
    /// Number of visible grid columns and rows.
    pub w: u16,
    pub h: u16,
    /// Absolute grid column/row of the top-left visible cell.
    pub col0: usize,
    pub row0: usize,
}

impl RadarGeom {
    /// Grid cell (col, row) under a screen coordinate, if inside the scope.
    pub fn grid_at(&self, mx: u16, my: u16) -> Option<(usize, usize)> {
        if mx >= self.x && mx < self.x.saturating_add(self.w) && my >= self.y && my < self.y.saturating_add(self.h) {
            Some((self.col0 + (mx - self.x) as usize, self.row0 + (my - self.y) as usize))
        } else {
            None
        }
    }

    /// Screen coordinate of a grid cell, if visible.
    pub fn screen_of(&self, col: usize, row: usize) -> Option<(u16, u16)> {
        if col >= self.col0 && row >= self.row0 {
            let dx = (col - self.col0) as u16;
            let dy = (row - self.row0) as u16;
            if dx < self.w && dy < self.h {
                return Some((self.x + dx, self.y + dy));
            }
        }
        None
    }
}

/// Ordered list of clickable rectangles.
#[derive(Debug, Clone, Default)]
pub struct HitMap {
    entries: Vec<(Rect, HitTarget)>,
}

impl HitMap {
    pub fn new() -> Self {
        HitMap::default()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn add(&mut self, rect: Rect, target: HitTarget) {
        if rect.width > 0 && rect.height > 0 {
            self.entries.push((rect, target));
        }
    }

    /// Target under a screen cell (0-based column, row). Topmost entry wins.
    pub fn hit(&self, x: u16, y: u16) -> Option<HitTarget> {
        let pos = Position::new(x, y);
        self.entries
            .iter()
            .rev()
            .find(|(r, _)| r.contains(pos))
            .map(|(_, t)| t.clone())
    }

    /// First rectangle registered for a target (used by tests and callers
    /// that need to know where something is on screen).
    pub fn rect_of(&self, target: &HitTarget) -> Option<Rect> {
        self.entries.iter().find(|(_, t)| t == target).map(|(r, _)| *r)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_entries_win() {
        let mut hits = HitMap::new();
        hits.add(Rect::new(0, 0, 20, 10), HitTarget::Panel(PanelKind::RadarScope));
        hits.add(Rect::new(5, 5, 3, 1), HitTarget::RadarCell { col: 40, row: 12 });
        assert_eq!(hits.hit(0, 0), Some(HitTarget::Panel(PanelKind::RadarScope)));
        assert_eq!(hits.hit(6, 5), Some(HitTarget::RadarCell { col: 40, row: 12 }));
        assert_eq!(hits.hit(19, 9), Some(HitTarget::Panel(PanelKind::RadarScope)));
        assert_eq!(hits.hit(25, 5), None);
        // Rect boundary is exclusive on the right/bottom.
        assert_eq!(hits.hit(20, 0), None);
        assert_eq!(hits.hit(0, 10), None);
    }

    #[test]
    fn empty_rects_are_ignored_and_rect_of_finds_targets() {
        let mut hits = HitMap::new();
        hits.add(Rect::new(0, 0, 0, 5), HitTarget::Tab(Tab::Radar));
        assert!(hits.is_empty());
        hits.add(Rect::new(2, 1, 8, 1), HitTarget::Tab(Tab::Radar));
        assert_eq!(hits.rect_of(&HitTarget::Tab(Tab::Radar)), Some(Rect::new(2, 1, 8, 1)));
        assert_eq!(hits.rect_of(&HitTarget::Tab(Tab::Help)), None);
        assert_eq!(hits.len(), 1);
        hits.clear();
        assert!(hits.is_empty());
    }

    #[test]
    fn radar_geometry_round_trip() {
        let g = RadarGeom { x: 10, y: 5, w: 30, h: 12, col0: 33, row0: 7 };
        assert_eq!(g.grid_at(10, 5), Some((33, 7)));
        assert_eq!(g.grid_at(39, 16), Some((62, 18)));
        assert_eq!(g.grid_at(40, 16), None);
        assert_eq!(g.screen_of(62, 18), Some((39, 16)));
        assert_eq!(g.screen_of(32, 7), None);
        assert_eq!(g.screen_of(33, 20), None);
    }
}
