//! Phosphor palettes for the tactical console look: amber (default) or green.
//! Every widget takes its colours from one `Palette`, so the two themes stay
//! consistent and tests can assert on exact RGB values.

use ratatui::style::{Color, Modifier, Style};

use crate::config::ThemeSetting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Main phosphor colour.
    pub fg: Color,
    /// Highlighted / selected text.
    pub bright: Color,
    /// Borders, ticks, secondary labels.
    pub dim: Color,
    /// Non-alert accent (cursor, sweep, links).
    pub accent: Color,
    /// Warnings and disagreements.
    pub warn: Color,
    /// Agree / OK indicators.
    pub ok: Color,
    /// Background of the selected row.
    pub sel_bg: Color,
    /// Background of the flashing alert banner.
    pub alert_bg: Color,
    /// Screen background.
    pub black: Color,
}

pub fn palette(theme: ThemeSetting) -> Palette {
    match theme {
        ThemeSetting::Amber => Palette {
            fg: Color::Rgb(255, 176, 0),
            bright: Color::Rgb(255, 224, 150),
            dim: Color::Rgb(136, 90, 0),
            accent: Color::Rgb(0, 229, 255),
            warn: Color::Rgb(255, 72, 48),
            ok: Color::Rgb(130, 255, 150),
            sel_bg: Color::Rgb(92, 58, 0),
            alert_bg: Color::Rgb(150, 20, 10),
            black: Color::Rgb(10, 8, 4),
        },
        ThemeSetting::Green => Palette {
            fg: Color::Rgb(64, 255, 120),
            bright: Color::Rgb(190, 255, 205),
            dim: Color::Rgb(28, 128, 60),
            accent: Color::Rgb(120, 225, 255),
            warn: Color::Rgb(255, 72, 48),
            ok: Color::Rgb(210, 255, 130),
            sel_bg: Color::Rgb(0, 80, 36),
            alert_bg: Color::Rgb(150, 20, 10),
            black: Color::Rgb(4, 10, 6),
        },
    }
}

impl Palette {
    /// Default text.
    pub fn base(&self) -> Style {
        Style::default().fg(self.fg).bg(self.black)
    }

    pub fn bright_s(&self) -> Style {
        Style::default().fg(self.bright).bg(self.black).add_modifier(Modifier::BOLD)
    }

    pub fn dim_s(&self) -> Style {
        Style::default().fg(self.dim).bg(self.black)
    }

    pub fn accent_s(&self) -> Style {
        Style::default().fg(self.accent).bg(self.black).add_modifier(Modifier::BOLD)
    }

    pub fn warn_s(&self) -> Style {
        Style::default().fg(self.warn).bg(self.black).add_modifier(Modifier::BOLD)
    }

    pub fn ok_s(&self) -> Style {
        Style::default().fg(self.ok).bg(self.black)
    }

    /// Selected row / active tab.
    pub fn sel(&self) -> Style {
        Style::default().fg(self.bright).bg(self.sel_bg).add_modifier(Modifier::BOLD)
    }

    /// Hovered row / item.
    pub fn hover(&self) -> Style {
        Style::default().fg(self.accent).bg(self.sel_bg).add_modifier(Modifier::BOLD)
    }

    /// Flashing alert banner (bright phase).
    pub fn alert(&self) -> Style {
        Style::default().fg(Color::Rgb(255, 244, 214)).bg(self.alert_bg).add_modifier(Modifier::BOLD)
    }

    /// Flashing alert banner (dim phase) and alert tags.
    pub fn alert_dim(&self) -> Style {
        Style::default().fg(self.warn).bg(self.black).add_modifier(Modifier::BOLD)
    }

    /// Box border: bright for the focused panel, dim otherwise.
    pub fn border(&self, focused: bool) -> Style {
        Style::default().fg(if focused { self.bright } else { self.dim }).bg(self.black)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amber_is_default_and_differs_from_green() {
        let a = palette(ThemeSetting::Amber);
        let g = palette(ThemeSetting::Green);
        assert_eq!(a.fg, Color::Rgb(255, 176, 0));
        assert_eq!(g.fg, Color::Rgb(64, 255, 120));
        assert_ne!(a.fg, g.fg);
        assert_ne!(a.bright, g.bright);
        // Warning red is shared; accents may differ per phosphor.
        assert_eq!(a.warn, g.warn);
        // Default theme is amber.
        assert_eq!(ThemeSetting::default(), ThemeSetting::Amber);
    }

    #[test]
    fn styles_use_palette_colours() {
        let p = palette(ThemeSetting::Amber);
        assert_eq!(p.base().fg, Some(p.fg));
        assert_eq!(p.base().bg, Some(p.black));
        assert_eq!(p.sel().bg, Some(p.sel_bg));
        assert_eq!(p.hover().fg, Some(p.accent));
        assert_eq!(p.alert().bg, Some(p.alert_bg));
        assert_eq!(p.border(true).fg, Some(p.bright));
        assert_eq!(p.border(false).fg, Some(p.dim));
    }
}
