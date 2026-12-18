//! Semantic color tokens (spec §10.1).
//!
//! The UI never hardcodes a color: every color comes from a [`Theme`]. The built-in dark
//! theme is one instance; later themes are data mapped onto the same tokens.
//! `Color32::from_rgb` belongs in this file only.

use eframe::egui::{self, Color32, Stroke};

/// Minimum sRGB distance (the range is 0 to about 441.7) between any two status colors,
/// so recording, busy, success, warning and error stay distinguishable (§10.1; checked
/// for the built-in theme, and the check for loaded themes later).
pub const MIN_STATUS_DISTANCE: f32 = 60.0;

/// One color per semantic role.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    /// Window and panel background.
    pub background: Color32,
    /// Raised areas: the widget body, frames, popups.
    pub surface: Color32,
    /// Primary text.
    pub text: Color32,
    /// Secondary text: hints, labels, timestamps.
    pub muted_text: Color32,
    /// Selection, links, focused controls.
    pub accent: Color32,
    /// Recording in progress (red).
    pub recording: Color32,
    /// Starting or processing (yellow).
    pub busy: Color32,
    /// Saved or delivered (green).
    pub success: Color32,
    /// Needs attention but still works: low disk, settings warnings (amber, apart from
    /// `busy`).
    pub warning: Color32,
    /// Failed or blocked (pink-red, apart from `recording`).
    pub error: Color32,
    /// Hairlines and the fill of inactive controls.
    pub border: Color32,
    /// Whole-window opacity of the widget (layered window alpha; per-pixel alpha does not
    /// work with the glow renderer, spike quirk 6).
    pub widget_alpha: u8,
}

impl Theme {
    /// The color of a problem: `error` or a warning.
    pub fn problem_color(&self, error: bool) -> Color32 {
        if error { self.error } else { self.warning }
    }
    /// The built-in dark theme.
    pub fn default_dark() -> Self {
        Self {
            background: Color32::from_rgb(23, 24, 28),
            surface: Color32::from_rgb(34, 36, 43),
            text: Color32::from_rgb(230, 232, 237),
            muted_text: Color32::from_rgb(160, 165, 176),
            accent: Color32::from_rgb(94, 162, 255),
            recording: Color32::from_rgb(235, 64, 64),
            busy: Color32::from_rgb(240, 210, 70),
            success: Color32::from_rgb(80, 200, 120),
            warning: Color32::from_rgb(255, 150, 40),
            error: Color32::from_rgb(255, 90, 140),
            border: Color32::from_rgb(64, 68, 78),
            widget_alpha: 215,
        }
    }

    /// The status colors, which must stay pairwise distinguishable.
    pub fn status_colors(&self) -> [Color32; 5] {
        [
            self.recording,
            self.busy,
            self.success,
            self.warning,
            self.error,
        ]
    }

    /// The tokens mapped onto egui's dark visuals.
    pub fn visuals(&self) -> egui::Visuals {
        let mut v = egui::Visuals::dark();
        v.override_text_color = Some(self.text);
        v.panel_fill = self.background;
        v.window_fill = self.surface;
        v.extreme_bg_color = self.background;
        v.faint_bg_color = self.surface;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.hyperlink_color = self.accent;
        v.warn_fg_color = self.warning;
        v.error_fg_color = self.error;
        v.selection.bg_fill = self.accent;
        // Selected text sits on the accent: dark text keeps it readable.
        v.selection.stroke = Stroke::new(1.0, self.background);
        v.widgets.noninteractive.bg_fill = self.surface;
        v.widgets.noninteractive.weak_bg_fill = self.surface;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.inactive.bg_fill = self.border;
        v.widgets.inactive.weak_bg_fill = self.border;
        v
    }

    /// Sets the context to egui's dark theme with this theme's visuals. The style is shared
    /// by every viewport of the context. `widget_alpha` is not part of it: the Win32 layer
    /// applies that to the widget window.
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(egui::Theme::Dark);
        ctx.set_visuals_of(egui::Theme::Dark, self.visuals());
    }
}

/// WCAG 2 contrast ratio of two opaque colors, 1.0–21.0, symmetric.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// WCAG relative luminance.
fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// Euclidean distance of two colors in sRGB space.
pub fn srgb_distance(a: Color32, b: Color32) -> f32 {
    let d = |x: u8, y: u8| f32::from(x) - f32::from(y);
    (d(a.r(), b.r()).powi(2) + d(a.g(), b.g()).powi(2) + d(a.b(), b.b()).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_colors_meet_wcag_aa_contrast() {
        let t = Theme::default_dark();
        assert!(contrast_ratio(t.text, t.background) >= 4.5);
        assert!(contrast_ratio(t.text, t.surface) >= 4.5);
        assert!(contrast_ratio(t.muted_text, t.background) >= 4.5);
        assert!(contrast_ratio(t.muted_text, t.surface) >= 4.5);
        let v = t.visuals();
        assert!(contrast_ratio(v.selection.stroke.color, v.selection.bg_fill) >= 4.5);
    }

    #[test]
    fn status_colors_pairwise_distinct() {
        let t = Theme::default_dark();
        let s = t.status_colors();
        for (i, a) in s.iter().enumerate() {
            assert!(contrast_ratio(*a, t.surface) >= 3.0, "{a:?} on surface");
            for b in &s[i + 1..] {
                assert!(
                    srgb_distance(*a, *b) >= MIN_STATUS_DISTANCE,
                    "{a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn default_widget_alpha_matches_spike_quirk_6() {
        assert_eq!(Theme::default_dark().widget_alpha, 215);
    }

    #[test]
    fn apply_sets_the_tokens() {
        let ctx = egui::Context::default();
        let t = Theme::default_dark();
        t.apply(&ctx);
        let v = ctx.style_of(egui::Theme::Dark).visuals.clone();
        assert_eq!(v.panel_fill, t.background);
        assert_eq!(v.override_text_color, Some(t.text));
        assert_eq!(ctx.theme(), egui::Theme::Dark);
    }

    #[test]
    fn contrast_ratio_extremes() {
        let r = contrast_ratio(Color32::WHITE, Color32::BLACK);
        assert!((r - 21.0).abs() < 0.01, "{r}");
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - r).abs() < 1e-6);
        assert!((contrast_ratio(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-6);
    }
}
