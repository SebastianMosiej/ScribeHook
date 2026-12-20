//! Fallback fonts for the scripts egui's own fonts lack (Chinese, Japanese, Korean, Thai,
//! Indic, Arabic, Hebrew and others): microphone names from Windows, names the user types
//! and transcripts can be in any of them. A Windows font is loaded only once text in its
//! script is shown, so a Latin-only setup never pays for a 20 MB CJK font.

use std::collections::HashSet;
use std::path::PathBuf;

use eframe::egui::{self, FontData, FontFamily, FontInsert, FontPriority, InsertFontFamily};

/// A group of scripts one Windows font covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Script {
    /// Chinese characters (Japanese kanji too).
    Han,
    /// Japanese kana.
    Kana,
    Hangul,
    Thai,
    /// Devanagari and the other Indic scripts.
    Indic,
    /// Anything else egui lacks (Arabic, Hebrew, Armenian, Georgian, ...): Segoe UI.
    Other,
}

/// The script a character needs a fallback font for; `None` when egui's own fonts have
/// it (Latin, Greek, Cyrillic, punctuation, symbols, emoji) or no font would help
/// (combining marks, variation selectors, private use, the replacement character).
fn script(c: char) -> Option<Script> {
    match u32::from(c) {
        0..=0x036F | 0x0370..=0x052F | 0x1E00..=0x1FFF | 0x2000..=0x2BFF => None,
        0xE000..=0xF8FF | 0xFE00..=0xFE0F | 0xFFF0..=0xFFFF => None,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7AF | 0xFFA0..=0xFFDF => {
            Some(Script::Hangul)
        }
        0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F => Some(Script::Kana),
        0x3000..=0x303F
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xF900..=0xFAFF
        | 0xFF00..=0xFF65
        | 0xFFE0..=0xFFEF
        | 0x20000..=0x3FFFF => Some(Script::Han),
        0x1F000.. => None,
        0x0E00..=0x0E7F => Some(Script::Thai),
        0x0900..=0x0DFF => Some(Script::Indic),
        _ => Some(Script::Other),
    }
}

/// Font files in the Windows fonts folder that cover `s`, in order of preference, with
/// the face to use in a collection. `japanese`: kana was seen, so Chinese characters
/// get a Japanese font (its forms of the shared characters).
fn candidates(s: Script, japanese: bool) -> &'static [(&'static str, u32)] {
    const JAPANESE: &[(&str, u32)] = &[("YuGothM.ttc", 0), ("meiryo.ttc", 0), ("msgothic.ttc", 0)];
    match s {
        Script::Kana => JAPANESE,
        Script::Han if japanese => JAPANESE,
        Script::Han => &[("msyh.ttc", 0), ("simsun.ttc", 0), ("YuGothM.ttc", 0)],
        Script::Hangul => &[("malgun.ttf", 0), ("gulim.ttc", 0)],
        Script::Thai => &[("LeelawUI.ttf", 0), ("tahoma.ttf", 0)],
        Script::Indic => &[("Nirmala.ttf", 0), ("mangal.ttf", 0)],
        Script::Other => &[("segoeui.ttf", 0), ("arial.ttf", 0)],
    }
}

/// The Windows fonts folder.
fn fonts_dir() -> PathBuf {
    let windows = std::env::var_os("WINDIR")
        .or_else(|| std::env::var_os("SystemRoot"))
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    windows.join("Fonts")
}

/// The fallback fonts installed so far.
#[derive(Default)]
pub struct Fallbacks {
    /// Scripts already handled, whether a font was found or not (a missing font is not
    /// looked for again).
    tried: HashSet<Script>,
}

impl Fallbacks {
    /// Installs into `ctx` a font for every script in `texts` not handled yet. Cheap when
    /// nothing new is there: a scan of the characters.
    pub fn cover<'a>(&mut self, ctx: &egui::Context, texts: impl IntoIterator<Item = &'a str>) {
        let mut needed = Vec::new();
        for c in texts.into_iter().flat_map(str::chars) {
            if let Some(s) = script(c)
                && !self.tried.contains(&s)
                && !needed.contains(&s)
            {
                needed.push(s);
            }
        }
        let japanese = needed.contains(&Script::Kana);
        for s in needed {
            self.tried.insert(s);
            match load(s, japanese) {
                Some((name, data)) => {
                    let families = [FontFamily::Proportional, FontFamily::Monospace]
                        .into_iter()
                        .map(|family| InsertFontFamily {
                            family,
                            priority: FontPriority::Lowest,
                        })
                        .collect();
                    ctx.add_font(FontInsert::new(name, data, families));
                    tracing::info!(font = name, "fallback font loaded");
                }
                None => tracing::warn!(script = ?s, "no fallback font found"),
            }
        }
    }
}

/// The first font of `s`'s candidates that can be read.
fn load(s: Script, japanese: bool) -> Option<(&'static str, FontData)> {
    let dir = fonts_dir();
    candidates(s, japanese).iter().find_map(|&(file, index)| {
        let bytes = std::fs::read(dir.join(file)).ok()?;
        let mut data = FontData::from_owned(bytes);
        data.index = index;
        Some((file, data))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn egui_s_own_scripts_need_no_fallback() {
        let combining_acute = '\u{0301}';
        let variation = '\u{FE0F}';
        for c in [
            'a',
            'ż',
            'Ω',
            'Ж',
            '—',
            '✓',
            '😀',
            'ệ',
            combining_acute,
            variation,
            '\u{FFFD}',
        ] {
            assert_eq!(script(c), None, "{c}");
        }
    }

    #[test]
    fn other_scripts_are_told_apart() {
        assert_eq!(script('マ'), Some(Script::Kana));
        assert_eq!(script('麦'), Some(Script::Han));
        assert_eq!(script('！'), Some(Script::Han), "fullwidth punctuation");
        assert_eq!(
            script('\u{20B9F}'),
            Some(Script::Han),
            "beyond the basic plane"
        );
        assert_eq!(script('마'), Some(Script::Hangul));
        assert_eq!(script('ไ'), Some(Script::Thai));
        assert_eq!(script('म'), Some(Script::Indic));
        assert_eq!(script('م'), Some(Script::Other));
        assert_eq!(script('ש'), Some(Script::Other));
    }

    /// Whether the proportional fonts of `ctx` draw `c`, after a pass that applies any
    /// font just added.
    fn draws(ctx: &egui::Context, c: char) -> bool {
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        ctx.fonts_mut(|f| f.has_glyph(&egui::FontId::proportional(14.0), c))
    }

    #[test]
    fn a_korean_device_name_gets_a_font_and_latin_text_loads_none() {
        let ctx = egui::Context::default();
        let mut fonts = Fallbacks::default();
        assert!(!draws(&ctx, '마'), "egui alone has no Hangul");
        fonts.cover(&ctx, ["Microphone (USB)"]);
        assert!(fonts.tried.is_empty());
        fonts.cover(&ctx, ["마이크 (USB)"]);
        assert!(fonts.tried.contains(&Script::Hangul));
        // Every Windows 10 and 11 has Malgun Gothic.
        assert!(draws(&ctx, '마'));
    }
}
