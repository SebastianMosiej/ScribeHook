//! The palettes behind each [`ThemeId`], mapped onto the semantic tokens.
//!
//! Every color is the palette's own published value (sources below). Where a palette's
//! usual pick for a role failed the contrast or status-distance checks, another color of
//! the same palette took its place. Where no color of the palette passes (the pale
//! accents of Everforest Light and Nord on Snow Storm), the palette's color is only
//! moved darker or lighter until it does ([`readable`]). Each choice is noted at its
//! theme.

use eframe::egui::Color32;
use scribehook_core::settings::ThemeId;

use super::{Theme, contrast_ratio, from_oklab, is_dark_ground, to_oklab};

/// A color from its `0xRRGGBB` hex value, as palettes publish them.
const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// One step of [`readable`] in OKLab lightness.
const READABLE_STEP: f32 = 0.005;
/// Enough steps of [`READABLE_STEP`] to cross the whole lightness range (0 to 1).
const READABLE_MAX_STEPS: u32 = 200;

/// `c` with its perceptual lightness lowered (on light grounds) or raised (on dark ones)
/// in small steps until it has at least `min` contrast with each of `grounds`. Hue and
/// chroma stay: the same color, readable there.
fn readable(c: Color32, grounds: &[Color32], min: f32) -> Color32 {
    let step = if grounds.iter().all(|g| is_dark_ground(*g)) {
        READABLE_STEP
    } else {
        -READABLE_STEP
    };
    let [mut l, a, b] = to_oklab(c);
    let mut out = c;
    for _ in 0..READABLE_MAX_STEPS {
        if grounds.iter().all(|g| contrast_ratio(out, *g) >= min) {
            break;
        }
        l = (l + step).clamp(0.0, 1.0);
        out = from_oklab([l, a, b]);
    }
    out
}

/// The theme's name as the user chose the set (§10.1): a proper name, never translated.
pub fn name(id: ThemeId) -> &'static str {
    match id {
        ThemeId::DefaultLight => "ScribeHook Light",
        ThemeId::DefaultDark => "ScribeHook Dark",
        ThemeId::GruvboxLight => "Gruvbox Light",
        ThemeId::GruvboxDark => "Gruvbox Dark",
        ThemeId::TokyoNightDay => "Tokyo Night Day",
        ThemeId::TokyoNightNight => "Tokyo Night Night",
        ThemeId::EverforestLight => "Everforest Light",
        ThemeId::EverforestNight => "Everforest Night",
        ThemeId::NordPolarDay => "Nord Polar Day",
        ThemeId::NordPolarNight => "Nord Polar Night",
    }
}

/// The tokens of `id`.
pub fn palette(id: ThemeId) -> Theme {
    match id {
        ThemeId::DefaultDark => default_dark(),
        ThemeId::DefaultLight => default_light(),
        ThemeId::GruvboxDark => gruvbox_dark(),
        ThemeId::GruvboxLight => gruvbox_light(),
        ThemeId::TokyoNightNight => tokyo_night(),
        ThemeId::TokyoNightDay => tokyo_night_day(),
        ThemeId::EverforestNight => everforest_dark(),
        ThemeId::EverforestLight => everforest_light(),
        ThemeId::NordPolarNight => nord(),
        ThemeId::NordPolarDay => nord_light(),
    }
}

/// The built-in dark theme (the app's own colors).
fn default_dark() -> Theme {
    Theme {
        background: hex(0x17181C),
        surface: hex(0x22242B),
        text: hex(0xE6E8ED),
        muted_text: hex(0xA0A5B0),
        accent: hex(0x5EA2FF),
        recording: hex(0xEB4040),
        busy: hex(0xF0D246),
        success: hex(0x50C878),
        warning: hex(0xFF9628),
        error: hex(0xFF5A8C),
        border: hex(0x40444E),
        widget_alpha: 215,
    }
}

/// The built-in light theme: the dark theme's roles on a light ground (the app's own
/// colors).
fn default_light() -> Theme {
    Theme {
        background: hex(0xF4F5F7),
        surface: hex(0xFFFFFF),
        text: hex(0x1C1E24),
        muted_text: hex(0x575D69),
        accent: hex(0x1A5FD0),
        recording: hex(0xC62828),
        busy: hex(0x8A7400),
        success: hex(0x1B7F3B),
        warning: hex(0xC25700),
        error: hex(0xA0157A),
        border: hex(0xC9CDD6),
        widget_alpha: 230,
    }
}

// Gruvbox: https://github.com/morhetz/gruvbox (README, "Palette").

/// Gruvbox dark (bright accents). Busy is aqua: the yellow sat too close to the orange.
fn gruvbox_dark() -> Theme {
    Theme {
        background: hex(0x282828), // bg0
        surface: hex(0x3C3836),    // bg1
        text: hex(0xEBDBB2),       // fg1
        muted_text: hex(0xBDAE93), // fg3
        accent: hex(0x83A598),     // bright blue
        recording: hex(0xFB4934),  // bright red
        busy: hex(0x8EC07C),       // bright aqua
        success: hex(0xB8BB26),    // bright green
        warning: hex(0xFABD2F),    // bright yellow
        error: hex(0xD3869B),      // bright purple
        border: hex(0x504945),     // bg2
        widget_alpha: 215,
    }
}

/// Gruvbox light (faded accents). Warning is the orange: the yellow was too pale on bg1.
fn gruvbox_light() -> Theme {
    Theme {
        background: hex(0xFBF1C7), // bg0
        surface: hex(0xEBDBB2),    // bg1
        text: hex(0x3C3836),       // fg1
        muted_text: hex(0x504945), // fg2
        accent: hex(0x076678),     // faded blue
        recording: hex(0x9D0006),  // faded red
        busy: hex(0x427B58),       // faded aqua
        success: hex(0x79740E),    // faded green
        warning: hex(0xAF3A03),    // faded orange
        error: hex(0x8F3F71),      // faded purple
        border: hex(0xD5C4A1),     // bg2
        widget_alpha: 230,
    }
}

// Tokyo Night: https://github.com/folke/tokyonight.nvim (extras/lua, "night" and "day").

/// Tokyo Night (night). Recording is red1 and error magenta, apart from the orange; busy
/// is cyan, apart from the yellow-orange.
fn tokyo_night() -> Theme {
    Theme {
        background: hex(0x1A1B26), // bg
        surface: hex(0x292E42),    // bg_highlight
        text: hex(0xC0CAF5),       // fg
        muted_text: hex(0xA9B1D6), // fg_dark
        accent: hex(0x7AA2F7),     // blue
        recording: hex(0xDB4B4B),  // red1
        busy: hex(0x7DCFFF),       // cyan
        success: hex(0x9ECE6A),    // green
        warning: hex(0xFF9E64),    // orange
        error: hex(0xBB9AF7),      // magenta
        border: hex(0x3B4261),     // fg_gutter
        widget_alpha: 215,
    }
}

/// Tokyo Night Day. Its foreground blue keeps 4.5:1 on the background only, so raised
/// areas use the background too and are set apart by the border. The accent is blue5
/// (the palette's blue is too light for selected text on it) and muted text blue6.
fn tokyo_night_day() -> Theme {
    Theme {
        background: hex(0xE1E2E7), // bg
        surface: hex(0xE1E2E7),    // bg
        text: hex(0x3760BF),       // fg
        muted_text: hex(0x2E5857), // blue6
        accent: hex(0x006A83),     // blue5
        recording: hex(0xC64343),  // red1
        busy: hex(0x007197),       // cyan
        success: hex(0x587539),    // green
        warning: hex(0xB15C00),    // orange
        error: hex(0x9854F1),      // magenta
        border: hex(0xA8AECB),     // fg_gutter
        widget_alpha: 230,
    }
}

// Everforest: https://github.com/sainnhe/everforest (palette.md, medium contrast).

/// Everforest dark. Its warm colors sit too close for five states: busy is blue, warning
/// the yellow (the orange is beside the red), error purple, and success the light
/// variant's green (the dark green is beside the yellow). Muted text is grey2, lightened
/// to read on bg1.
fn everforest_dark() -> Theme {
    let (bg0, bg1) = (hex(0x2D353B), hex(0x343F44));
    Theme {
        background: bg0,
        surface: bg1,
        text: hex(0xD3C6AA),                                   // fg
        muted_text: readable(hex(0x9DA9A0), &[bg0, bg1], 4.5), // grey2
        accent: hex(0x83C092),                                 // aqua
        recording: hex(0xE67E80),                              // red
        busy: hex(0x7FBBB3),                                   // blue
        success: hex(0x8DA101),                                // green (light variant)
        warning: hex(0xDBBC7F),                                // yellow
        error: hex(0xD699B6),                                  // purple
        border: hex(0x475258),                                 // bg3
        widget_alpha: 215,
    }
}

/// Everforest light. Its accents are too pale for text on its ground: each is darkened
/// until it reads (3:1 for states, 4.5:1 for muted text and the accent). Roles as in the
/// dark variant: busy blue, warning yellow, error purple.
fn everforest_light() -> Theme {
    let (bg0, bg1) = (hex(0xFDF6E3), hex(0xF4F0D9));
    let state = |c| readable(hex(c), &[bg0, bg1], 3.0);
    Theme {
        background: bg0,
        surface: bg1,
        text: hex(0x5C6A72),                                   // fg
        muted_text: readable(hex(0x829181), &[bg0, bg1], 4.5), // grey2
        accent: readable(hex(0x35A77C), &[bg0, bg1], 4.5),     // aqua
        recording: state(0xF85552),                            // red
        busy: state(0x3A94C5),                                 // blue
        success: state(0x8DA101),                              // green
        warning: state(0xDFA000),                              // yellow
        error: state(0xDF69BA),                                // purple
        border: hex(0xE6E2CC),                                 // bg3
        widget_alpha: 230,
    }
}

// Nord: https://www.nordtheme.com/docs/colors-and-palettes (nord0–nord15).

/// Nord (Polar Night ground, Snow Storm text, Aurora states). The orange sits beside the
/// red, so warning is the yellow and busy a Frost blue; the red is lightened to read on
/// nord1.
fn nord() -> Theme {
    let (nord0, nord1) = (hex(0x2E3440), hex(0x3B4252));
    Theme {
        background: nord0,
        surface: nord1,
        text: hex(0xECEFF4),                               // nord6
        muted_text: hex(0xD8DEE9),                         // nord4
        accent: hex(0x88C0D0),                             // nord8
        recording: readable(hex(0xBF616A), &[nord1], 3.0), // nord11
        busy: hex(0x81A1C1),                               // nord9
        success: hex(0xA3BE8C),                            // nord14
        warning: hex(0xEBCB8B),                            // nord13
        error: hex(0xB48EAD),                              // nord15
        border: hex(0x4C566A),                             // nord3
        widget_alpha: 215,
    }
}

/// Nord light (Snow Storm ground, Polar Night text). Roles as in the dark variant; the
/// Aurora and Frost colors are too pale on snow, so each is darkened until it reads.
/// Their hues sit close at one lightness, so success and error are darkened further
/// (to 4.5:1) to keep the five states apart.
fn nord_light() -> Theme {
    let (nord6, nord5) = (hex(0xECEFF4), hex(0xE5E9F0));
    let state = |c| readable(hex(c), &[nord6, nord5], 3.0);
    let deep = |c| readable(hex(c), &[nord6, nord5], 4.5);
    Theme {
        background: nord6,
        surface: nord5,
        text: hex(0x2E3440),                                   // nord0
        muted_text: hex(0x4C566A),                             // nord3
        accent: readable(hex(0x5E81AC), &[nord6, nord5], 4.5), // nord10
        recording: state(0xBF616A),                            // nord11
        busy: state(0x5E81AC),                                 // nord10
        success: deep(0xA3BE8C),                               // nord14
        warning: state(0xEBCB8B),                              // nord13
        error: deep(0xB48EAD),                                 // nord15
        border: hex(0xD8DEE9),                                 // nord4
        widget_alpha: 230,
    }
}
