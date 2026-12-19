//! Semantic color tokens (spec §10.1).
//!
//! The UI never hardcodes a color: every color comes from a [`Theme`], and every theme
//! is data ([`palettes`]) mapped onto the same tokens. Colors are written in this
//! module only.

pub mod palettes;

use eframe::egui::{self, Color32, Stroke};
use scribehook_core::settings::{ThemeChoice, ThemeId};

/// Minimum perceptual distance ([`oklab_distance`]; about 0.02 is barely noticeable)
/// between any two status colors, so recording, busy, success, warning and error stay
/// distinguishable (§10.1; checked for every theme).
pub const MIN_STATUS_DISTANCE: f32 = 0.075;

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

    /// The theme `id`.
    pub fn of(id: ThemeId) -> Self {
        palettes::palette(id)
    }

    /// A dark ground: egui's dark base visuals fit it.
    pub fn is_dark(&self) -> bool {
        is_dark_ground(self.background)
    }

    /// The color of selected text, which sits on the accent: the ground or the text,
    /// whichever reads better there.
    pub fn on_accent(&self) -> Color32 {
        if contrast_ratio(self.background, self.accent) >= contrast_ratio(self.text, self.accent) {
            self.background
        } else {
            self.text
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

    /// The tokens mapped onto egui's light or dark visuals, by the ground.
    pub fn visuals(&self) -> egui::Visuals {
        let mut v = if self.is_dark() {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        // Text takes the color of its widget's state, not one override: an override is
        // baked into every label, so selected items would keep it on the accent instead
        // of the selection's own text color.
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.fg_stroke.color = self.text;
        }
        v.panel_fill = self.background;
        v.window_fill = self.surface;
        v.extreme_bg_color = self.background;
        v.faint_bg_color = self.surface;
        v.window_stroke = Stroke::new(1.0, self.border);
        v.hyperlink_color = self.accent;
        v.warn_fg_color = self.warning;
        v.error_fg_color = self.error;
        v.selection.bg_fill = self.accent;
        v.selection.stroke = Stroke::new(1.0, self.on_accent());
        v.widgets.noninteractive.bg_fill = self.surface;
        v.widgets.noninteractive.weak_bg_fill = self.surface;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.inactive.bg_fill = self.border;
        v.widgets.inactive.weak_bg_fill = self.border;
        v
    }

    /// Sets the context to egui's light or dark theme (by the ground) with this theme's
    /// visuals. The style is shared by every viewport of the context. `widget_alpha` is
    /// not part of it: the Win32 layer applies that to the widget window.
    pub fn apply(&self, ctx: &egui::Context) {
        let base = if self.is_dark() {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(base);
        ctx.set_visuals_of(base, self.visuals());
    }
}

/// The theme to use for `choice` while Windows is in dark mode (`system_dark`) or not.
pub fn resolve(choice: ThemeChoice, system_dark: bool) -> ThemeId {
    match choice {
        ThemeChoice::Fixed { theme } => theme,
        ThemeChoice::FollowSystem { light, dark } => {
            if system_dark {
                dark
            } else {
                light
            }
        }
    }
}

/// WCAG 2 contrast ratio of two opaque colors, 1.0–21.0, symmetric.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// A ground dark enough for light text (and for egui's dark visuals).
pub(crate) fn is_dark_ground(c: Color32) -> bool {
    luminance(c) < 0.5
}

/// WCAG relative luminance.
pub(crate) fn luminance(c: Color32) -> f32 {
    0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
}

/// sRGB channel to linear light.
fn linear(v: u8) -> f32 {
    let s = f32::from(v) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light to an sRGB channel (clamped to the gamut).
fn encoded(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// The color in OKLab: perceptual lightness and two color axes.
pub(crate) fn to_oklab(c: Color32) -> [f32; 3] {
    let (r, g, b) = (linear(c.r()), linear(c.g()), linear(c.b()));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// The sRGB color of an OKLab value (clamped to the gamut).
pub(crate) fn from_oklab([l, a, b]: [f32; 3]) -> Color32 {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_.powi(3), m_.powi(3), s_.powi(3));
    Color32::from_rgb(
        encoded(4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3),
        encoded(-1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3),
        encoded(-0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3),
    )
}

/// Perceptual distance of two colors: Euclidean distance in OKLab.
pub fn oklab_distance(a: Color32, b: Color32) -> f32 {
    let (x, y) = (to_oklab(a), to_oklab(b));
    ((x[0] - y[0]).powi(2) + (x[1] - y[1]).powi(2) + (x[2] - y[2]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The color egui paints `text` in, drawn as a label that is `selected` or not.
    fn painted_text_color(t: &Theme, text: &str, selected: bool) -> Color32 {
        let ctx = egui::Context::default();
        t.apply(&ctx);
        let mut found = None;
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = ui.selectable_label(selected, text);
            });
            out.textures_delta.clear();
            let mut stack: Vec<egui::Shape> = out.shapes.into_iter().map(|c| c.shape).collect();
            while let Some(shape) = stack.pop() {
                match shape {
                    egui::Shape::Vec(inner) => stack.extend(inner),
                    egui::Shape::Text(s) if s.galley.text() == text => {
                        let section = s.galley.job.sections.first().map(|x| x.format.color);
                        found = Some(
                            s.override_text_color
                                .or(section.filter(|c| *c != Color32::PLACEHOLDER))
                                .unwrap_or(s.fallback_color),
                        );
                    }
                    _ => {}
                }
            }
        }
        found.expect("the label was painted")
    }

    #[test]
    fn selected_and_plain_labels_are_readable_as_painted() {
        for id in ThemeId::ALL {
            let t = Theme::of(id);
            let on = painted_text_color(&t, "Tab", true);
            let r = contrast_ratio(on, t.accent);
            assert!(
                r >= 4.5,
                "{id:?}: selected text {on:?} on {:?} is {r:.2}",
                t.accent
            );
            let off = painted_text_color(&t, "Tab", false);
            assert_eq!(off, t.text, "{id:?}: plain text");
        }
    }

    /// Every failed check of `t`, as text (empty when it passes).
    fn violations(t: &Theme) -> Vec<String> {
        let mut out = Vec::new();
        let mut need = |what: &str, a: Color32, b: Color32, min: f32| {
            let r = contrast_ratio(a, b);
            if r < min {
                out.push(format!("{what}: {r:.2} < {min}"));
            }
        };
        need("text on background", t.text, t.background, 4.5);
        need("text on surface", t.text, t.surface, 4.5);
        need("muted on background", t.muted_text, t.background, 4.5);
        need("muted on surface", t.muted_text, t.surface, 4.5);
        let v = t.visuals();
        need(
            "selection",
            v.selection.stroke.color,
            v.selection.bg_fill,
            4.5,
        );
        let mut dist = Vec::new();
        let names = ["recording", "busy", "success", "warning", "error"];
        let s = t.status_colors();
        for (i, a) in s.iter().enumerate() {
            need(&format!("{} on surface", names[i]), *a, t.surface, 3.0);
            for (j, b) in s.iter().enumerate().skip(i + 1) {
                let d = oklab_distance(*a, *b);
                if d < MIN_STATUS_DISTANCE {
                    dist.push(format!("{} vs {}: {d:.3}", names[i], names[j]));
                }
            }
        }
        out.extend(dist);
        out
    }

    #[test]
    fn every_theme_meets_contrast_and_status_distance() {
        let failed: Vec<String> = ThemeId::ALL
            .iter()
            .flat_map(|id| {
                violations(&Theme::of(*id))
                    .into_iter()
                    .map(move |v| format!("{}: {v}", palettes::name(*id)))
            })
            .collect();
        assert!(failed.is_empty(), "\n{}", failed.join("\n"));
    }

    #[test]
    fn light_themes_are_light_and_dark_themes_dark() {
        for id in ThemeId::ALL {
            assert_eq!(
                Theme::of(id).is_dark(),
                id.is_dark(),
                "{}",
                palettes::name(id)
            );
        }
    }

    #[test]
    fn resolve_follows_system_and_fixed() {
        let follow = ThemeChoice::FollowSystem {
            light: ThemeId::GruvboxLight,
            dark: ThemeId::NordPolarNight,
        };
        let fixed = ThemeChoice::Fixed {
            theme: ThemeId::EverforestLight,
        };
        for (choice, system_dark, want) in [
            (follow, false, ThemeId::GruvboxLight),
            (follow, true, ThemeId::NordPolarNight),
            (fixed, false, ThemeId::EverforestLight),
            (fixed, true, ThemeId::EverforestLight),
        ] {
            assert_eq!(resolve(choice, system_dark), want);
        }
    }

    #[test]
    fn apply_uses_light_base_for_light_themes() {
        let ctx = egui::Context::default();
        let light = Theme::of(ThemeId::GruvboxLight);
        light.apply(&ctx);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert_eq!(
            ctx.style_of(egui::Theme::Light).visuals.panel_fill,
            light.background
        );
        assert!(!ctx.style_of(egui::Theme::Light).visuals.dark_mode);
        let dark = Theme::of(ThemeId::NordPolarNight);
        dark.apply(&ctx);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        let v = ctx.style_of(egui::Theme::Dark).visuals.clone();
        assert_eq!(v.panel_fill, dark.background);
        assert_eq!(v.override_text_color, None);
        assert_eq!(v.widgets.noninteractive.fg_stroke.color, dark.text);
    }

    #[test]
    fn theme_names_are_unique() {
        let mut names: Vec<_> = ThemeId::ALL.iter().map(|t| palettes::name(*t)).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ThemeId::ALL.len());
    }

    #[test]
    fn default_widget_alpha_matches_spike_quirk_6() {
        assert_eq!(Theme::of(ThemeId::DefaultDark).widget_alpha, 215);
    }

    #[test]
    fn oklab_round_trips_and_measures() {
        for c in [
            Color32::BLACK,
            Color32::WHITE,
            Color32::from_rgb(191, 97, 106),
        ] {
            assert_eq!(from_oklab(to_oklab(c)), c);
        }
        let white = to_oklab(Color32::WHITE);
        assert!((white[0] - 1.0).abs() < 1e-3, "{white:?}");
        assert!((oklab_distance(Color32::BLACK, Color32::WHITE) - 1.0).abs() < 1e-3);
        assert!(oklab_distance(Color32::WHITE, Color32::WHITE) < 1e-6);
    }

    #[test]
    fn contrast_ratio_extremes() {
        let r = contrast_ratio(Color32::WHITE, Color32::BLACK);
        assert!((r - 21.0).abs() < 0.01, "{r}");
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - r).abs() < 1e-6);
        assert!((contrast_ratio(Color32::WHITE, Color32::WHITE) - 1.0).abs() < 1e-6);
    }
}
