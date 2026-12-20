//! The tray icon: its state, tooltip and translated menu (spec §6.7).
//!
//! The pure part ([`tray_state`], [`menu_model`], [`tooltip`]) decides what to show; [`Tray`]
//! owns the native icon and menu and applies a model, touching only what changed. Create
//! and sync it on the UI thread: Windows delivers its messages there.

use scribehook_core::disk::DiskStatus;
use scribehook_core::pipeline::QueueSummary;
use tray_icon::menu::{
    IsMenuItem, Menu, MenuId as NativeMenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::glyph;
use crate::i18n::{self, Lang, T};
use crate::runtime::snapshot::RecPhaseView;
use crate::theme::Theme;
use crate::win::toast::BalloonTarget;

/// What the icon shows, by priority: [`TrayState::Recording`] first, then
/// [`TrayState::Error`], [`TrayState::Warning`], [`TrayState::Processing`], [`TrayState::Normal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayState {
    /// Nothing to report.
    Normal,
    /// A recording is running.
    Recording,
    /// Jobs are waiting or being sent, or a recording is being saved.
    Processing,
    /// Low disk space, or failed jobs left unattended too long.
    Warning,
    /// Failed jobs, or too little disk space to record.
    Error,
}

/// The state for the icon. Recording counts only from `Live` ([`RecPhaseView::Recording`]);
/// a recording being saved ([`RecPhaseView::Finishing`]) counts as processing.
pub fn tray_state(
    phase: &RecPhaseView,
    q: &QueueSummary,
    disk: DiskStatus,
    overdue_failed: usize,
) -> TrayState {
    if phase.is_live() {
        TrayState::Recording
    } else if q.failed > 0 || disk == DiskStatus::Block {
        TrayState::Error
    } else if disk == DiskStatus::Warn || overdue_failed > 0 {
        TrayState::Warning
    } else if q.pending > 0 || *phase == RecPhaseView::Finishing {
        TrayState::Processing
    } else {
        TrayState::Normal
    }
}

/// A tray menu command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MenuId {
    /// Start, or stop and send (the same toggle as the hotkey).
    RecordStop,
    /// Retry every failed job.
    RetryAll,
    /// Open the folder holding the queue.
    OpenQueueFolder,
    /// Open the main window.
    Settings,
    /// Open the log folder.
    OpenLog,
    /// Put the widget back in its default place.
    ResetWidget,
    /// Quit the app.
    Quit,
}

impl MenuId {
    /// Every command.
    pub const ALL: [MenuId; 7] = [
        MenuId::RecordStop,
        MenuId::RetryAll,
        MenuId::OpenQueueFolder,
        MenuId::Settings,
        MenuId::OpenLog,
        MenuId::ResetWidget,
        MenuId::Quit,
    ];

    /// The native menu item's id.
    pub fn key(self) -> &'static str {
        match self {
            MenuId::RecordStop => "record_stop",
            MenuId::RetryAll => "retry_all",
            MenuId::OpenQueueFolder => "open_queue_folder",
            MenuId::Settings => "settings",
            MenuId::OpenLog => "open_log",
            MenuId::ResetWidget => "reset_widget",
            MenuId::Quit => "quit",
        }
    }

    /// The command of a native menu item's id.
    pub fn from_key(key: &str) -> Option<MenuId> {
        MenuId::ALL.into_iter().find(|id| id.key() == key)
    }
}

/// One entry of the tray menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuItemModel {
    /// A command.
    Item {
        /// The command it triggers.
        id: MenuId,
        /// Translated text.
        label: String,
        /// Greyed out when false.
        enabled: bool,
    },
    /// A submenu with its entries.
    Submenu {
        /// Translated title.
        label: String,
        /// Entries inside the submenu.
        items: Vec<MenuItemModel>,
    },
    /// A separator line.
    Separator,
}

/// The tray menu in `lang`: Record or Stop, the "Queue (N pending, M errors)" submenu
/// (Retry all, Open folder), Settings, Open log, Reset widget position, Quit. `busy`: a
/// transcription test holds the microphone or the queue is moving, so Record is disabled.
pub fn menu_model(
    lang: Lang,
    phase: &RecPhaseView,
    q: &QueueSummary,
    busy: bool,
) -> Vec<MenuItemModel> {
    let item = |id, key, enabled| MenuItemModel::Item {
        id,
        label: i18n::t(lang, key).to_string(),
        enabled,
    };
    let record = if phase.is_active() {
        item(MenuId::RecordStop, T::TrayStop, true)
    } else {
        // While a recording is being saved there is nothing to toggle.
        item(
            MenuId::RecordStop,
            T::TrayRecord,
            *phase != RecPhaseView::Finishing && !busy,
        )
    };
    vec![
        record,
        MenuItemModel::Separator,
        MenuItemModel::Submenu {
            label: i18n::queue_summary(lang, q.pending, q.failed),
            items: vec![
                item(MenuId::RetryAll, T::TrayRetryAll, q.failed > 0),
                item(MenuId::OpenQueueFolder, T::TrayOpenFolder, true),
            ],
        },
        MenuItemModel::Separator,
        item(MenuId::Settings, T::TraySettings, true),
        item(MenuId::OpenLog, T::TrayOpenLog, true),
        item(MenuId::ResetWidget, T::TrayResetWidget, true),
        MenuItemModel::Separator,
        item(MenuId::Quit, T::TrayQuit, true),
    ]
}

/// The longest tooltip Windows shows (`NOTIFYICONDATAW::szTip` holds 128 UTF-16 units
/// with the terminating zero).
pub const TOOLTIP_MAX: usize = 127;

/// "ScribeHook 1.0.0 – Queue (N pending, M errors)", cut to [`TOOLTIP_MAX`] UTF-16 units.
pub fn tooltip(lang: Lang, q: &QueueSummary) -> String {
    let full = format!(
        "{} {} – {}",
        crate::app::ROOT_TITLE,
        env!("CARGO_PKG_VERSION"),
        i18n::queue_summary(lang, q.pending, q.failed)
    );
    let mut units = 0;
    full.chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= TOOLTIP_MAX
        })
        .collect()
}

/// A native menu entry, kept to relabel it in place.
enum Handle {
    Item(MenuItem),
    Submenu(Submenu),
    Separator,
}

/// The native tray icon and menu, and what they show.
pub struct Tray {
    icon: TrayIcon,
    /// The entries in model order, submenu entries right after their submenu.
    handles: Vec<Handle>,
    shown_model: Vec<MenuItemModel>,
    /// The icon's body and dot colors: a new state or a new theme redraws it.
    shown_colors: IconColors,
    shown_tooltip: String,
}

impl Tray {
    /// Creates the icon with `model`, `state` and `tooltip`; `theme` colors the glyph.
    /// The menu opens on a right click; a left double-click is left to the caller's
    /// `TrayIconEvent` handler (opening it on a left click would swallow the double-click).
    ///
    /// # Errors
    /// The icon could not be added (no taskbar, or the shell refused it).
    pub fn new(
        theme: &Theme,
        model: Vec<MenuItemModel>,
        state: TrayState,
        tooltip: String,
    ) -> Result<Self, tray_icon::Error> {
        let (menu, handles) = build_menu(&model);
        let colors = icon_colors(theme, state);
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_icon(icon(colors))
            .with_tooltip(&tooltip)
            .build()?;
        Ok(Self {
            icon,
            handles,
            shown_model: model,
            shown_colors: colors,
            shown_tooltip: tooltip,
        })
    }

    /// Where notices go as balloons when toasts fail (`None`: the shell lost the icon).
    pub fn balloon_target(&self) -> Option<BalloonTarget> {
        BalloonTarget::find(self.icon.window_handle() as isize)
    }

    /// Shows `model`, `state` and `tooltip` in `theme`'s colors, changing only what differs
    /// from what is shown. The menu's structure is fixed ([`menu_model`]): labels (also
    /// after a language switch) and enabled flags are set in place, never by rebuilding a
    /// menu that may be open.
    pub fn sync(
        &mut self,
        theme: &Theme,
        model: Vec<MenuItemModel>,
        state: TrayState,
        tooltip: String,
    ) {
        let colors = icon_colors(theme, state);
        if colors != self.shown_colors {
            if let Err(e) = self.icon.set_icon(Some(icon(colors))) {
                tracing::warn!(error = ?e, "tray icon not updated");
            }
            self.shown_colors = colors;
        }
        if tooltip != self.shown_tooltip {
            if let Err(e) = self.icon.set_tooltip(Some(&tooltip)) {
                tracing::warn!(error = ?e, "tray tooltip not updated");
            }
            self.shown_tooltip = tooltip;
        }
        if model == self.shown_model {
            return;
        }
        debug_assert!(
            shape(&model) == shape(&self.shown_model),
            "menu structure changed"
        );
        for (handle, entry) in self.handles.iter().zip(flatten(&model)) {
            match (handle, entry) {
                (Handle::Item(h), MenuItemModel::Item { label, enabled, .. }) => {
                    h.set_text(label);
                    h.set_enabled(*enabled);
                }
                (Handle::Submenu(h), MenuItemModel::Submenu { label, .. }) => h.set_text(label),
                // Separators carry nothing; kinds always match (same structure).
                _ => {}
            }
        }
        self.shown_model = model;
    }
}

/// The glyph's body and dot colors.
type IconColors = ([u8; 4], [u8; 4]);

/// The colors for `state`: the theme's surface as the body, the state's token as the dot.
fn icon_colors(theme: &Theme, state: TrayState) -> IconColors {
    let dot = match state {
        TrayState::Normal => theme.muted_text,
        TrayState::Recording => theme.recording,
        TrayState::Processing => theme.busy,
        TrayState::Warning => theme.warning,
        TrayState::Error => theme.error,
    };
    (theme.surface.to_array(), dot.to_array())
}

/// The tray icon: the app's glyph in `colors`.
fn icon((body, dot): IconColors) -> Icon {
    const SIZE: u32 = 32;
    let rgba = glyph::draw(SIZE, body, dot).concat();
    Icon::from_rgba(rgba, SIZE, SIZE).expect("the glyph has SIZE×SIZE RGBA pixels")
}
/// The entries in the order `Tray::handles` keeps them.
fn flatten(model: &[MenuItemModel]) -> Vec<&MenuItemModel> {
    let mut out = Vec::new();
    for entry in model {
        out.push(entry);
        if let MenuItemModel::Submenu { items, .. } = entry {
            out.extend(flatten(items));
        }
    }
    out
}

/// An entry's kind (and command), without its text.
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Item(MenuId),
    Submenu,
    Separator,
}

/// The menu's structure: what must stay equal for labels to be set in place.
fn shape(model: &[MenuItemModel]) -> Vec<Kind> {
    flatten(model)
        .into_iter()
        .map(|e| match e {
            MenuItemModel::Item { id, .. } => Kind::Item(*id),
            MenuItemModel::Submenu { .. } => Kind::Submenu,
            MenuItemModel::Separator => Kind::Separator,
        })
        .collect()
}
/// The native menu for `model`, and its entries in [`flatten`] order.
fn build_menu(model: &[MenuItemModel]) -> (Menu, Vec<Handle>) {
    let menu = Menu::new();
    let mut handles = Vec::new();
    for entry in model {
        let item = native(entry, &mut handles);
        if let Err(e) = menu.append(item.as_ref()) {
            tracing::warn!(error = ?e, "tray menu entry not added");
        }
    }
    (menu, handles)
}

/// The native entry for `entry` (with its submenu entries); records the handles.
fn native(entry: &MenuItemModel, handles: &mut Vec<Handle>) -> Box<dyn IsMenuItem> {
    match entry {
        MenuItemModel::Item { id, label, enabled } => {
            let item = MenuItem::with_id(NativeMenuId::new(id.key()), label, *enabled, None);
            handles.push(Handle::Item(item.clone()));
            Box::new(item)
        }
        MenuItemModel::Submenu { label, items } => {
            let sub = Submenu::new(label, true);
            handles.push(Handle::Submenu(sub.clone()));
            for child in items {
                let item = native(child, handles);
                if let Err(e) = sub.append(item.as_ref()) {
                    tracing::warn!(error = ?e, "tray submenu entry not added");
                }
            }
            Box::new(sub)
        }
        MenuItemModel::Separator => {
            handles.push(Handle::Separator);
            Box::new(PredefinedMenuItem::separator())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scribehook_core::settings::ThemeId;

    fn q(pending: usize, failed: usize) -> QueueSummary {
        QueueSummary {
            pending,
            failed,
            ..Default::default()
        }
    }

    fn recording() -> RecPhaseView {
        RecPhaseView::Recording {
            since: std::time::Instant::now(),
            device_name: "Mic".into(),
        }
    }

    #[test]
    fn tray_state_follows_priority_order() {
        use DiskStatus::{Block, Ok, Warn};
        use TrayState as S;
        let idle = RecPhaseView::Idle;
        // Each state alone.
        assert_eq!(tray_state(&idle, &q(0, 0), Ok, 0), S::Normal);
        assert_eq!(tray_state(&idle, &q(1, 0), Ok, 0), S::Processing);
        assert_eq!(
            tray_state(&RecPhaseView::Finishing, &q(0, 0), Ok, 0),
            S::Processing
        );
        assert_eq!(tray_state(&idle, &q(0, 0), Warn, 0), S::Warning);
        assert_eq!(tray_state(&idle, &q(0, 0), Ok, 1), S::Warning);
        assert_eq!(tray_state(&idle, &q(0, 1), Ok, 0), S::Error);
        assert_eq!(tray_state(&idle, &q(0, 0), Block, 0), S::Error);
        assert_eq!(tray_state(&recording(), &q(0, 0), Ok, 0), S::Recording);
        // Each pair: the higher one wins.
        assert_eq!(tray_state(&recording(), &q(1, 1), Block, 1), S::Recording);
        assert_eq!(tray_state(&idle, &q(1, 1), Warn, 1), S::Error);
        assert_eq!(tray_state(&idle, &q(1, 0), Warn, 0), S::Warning);
        assert_eq!(tray_state(&idle, &q(1, 0), Ok, 1), S::Warning);
        // Starting is not recording yet (the tray shows Recording only from Live).
        assert_eq!(
            tray_state(&RecPhaseView::Starting, &q(0, 0), Ok, 0),
            S::Normal
        );
        assert_eq!(
            tray_state(&RecPhaseView::Saved, &q(1, 0), Ok, 0),
            S::Processing
        );
    }

    fn labels(model: &[MenuItemModel]) -> Vec<String> {
        flatten(model)
            .into_iter()
            .filter_map(|e| match e {
                MenuItemModel::Item { label, .. } | MenuItemModel::Submenu { label, .. } => {
                    Some(label.clone())
                }
                MenuItemModel::Separator => None,
            })
            .collect()
    }

    fn item(model: &[MenuItemModel], id: MenuId) -> (String, bool) {
        flatten(model)
            .into_iter()
            .find_map(|e| match e {
                MenuItemModel::Item {
                    id: i,
                    label,
                    enabled,
                } if *i == id => Some((label.clone(), *enabled)),
                _ => None,
            })
            .expect("item in the menu")
    }

    #[test]
    fn menu_labels_follow_language() {
        for lang in [Lang::En, Lang::Pl] {
            let m = menu_model(lang, &RecPhaseView::Idle, &q(2, 1), false);
            for (id, key) in [
                (MenuId::RecordStop, T::TrayRecord),
                (MenuId::RetryAll, T::TrayRetryAll),
                (MenuId::OpenQueueFolder, T::TrayOpenFolder),
                (MenuId::Settings, T::TraySettings),
                (MenuId::OpenLog, T::TrayOpenLog),
                (MenuId::ResetWidget, T::TrayResetWidget),
                (MenuId::Quit, T::TrayQuit),
            ] {
                assert_eq!(item(&m, id).0, i18n::t(lang, key), "{lang:?} {id:?}");
            }
            assert!(labels(&m).contains(&i18n::queue_summary(lang, 2, 1)));
        }
    }

    #[test]
    fn language_switch_relabels_tray_menu() {
        let (phase, queue) = (RecPhaseView::Idle, q(2, 1));
        let (en, pl) = (
            menu_model(Lang::En, &phase, &queue, false),
            menu_model(Lang::Pl, &phase, &queue, false),
        );
        assert_eq!(
            shape(&en),
            shape(&pl),
            "same structure: relabelled in place"
        );
        for (a, b) in labels(&en).iter().zip(labels(&pl).iter()) {
            assert_ne!(a, b);
        }
    }

    #[test]
    fn record_item_follows_the_phase() {
        let none = q(0, 0);
        assert_eq!(
            item(
                &menu_model(Lang::En, &RecPhaseView::Idle, &none, false),
                MenuId::RecordStop
            ),
            (i18n::t(Lang::En, T::TrayRecord).to_string(), true)
        );
        for phase in [RecPhaseView::Starting, recording()] {
            assert_eq!(
                item(
                    &menu_model(Lang::En, &phase, &none, false),
                    MenuId::RecordStop
                ),
                (i18n::t(Lang::En, T::TrayStop).to_string(), true)
            );
        }
        let finishing = menu_model(Lang::En, &RecPhaseView::Finishing, &none, false);
        let testing = menu_model(Lang::En, &RecPhaseView::Idle, &none, true);
        assert_eq!(
            item(&testing, MenuId::RecordStop),
            (i18n::t(Lang::En, T::TrayRecord).to_string(), false),
            "a transcription test holds the microphone"
        );
        assert!(
            !item(&finishing, MenuId::RecordStop).1,
            "nothing to toggle while saving"
        );
    }

    #[test]
    fn retry_all_needs_failed_jobs() {
        let m = |failed| menu_model(Lang::En, &RecPhaseView::Idle, &q(0, failed), false);
        assert!(!item(&m(0), MenuId::RetryAll).1);
        assert!(item(&m(2), MenuId::RetryAll).1);
    }

    #[test]
    fn tooltip_contains_version_and_counts_and_fits_127() {
        for lang in [Lang::En, Lang::Pl] {
            let t = tooltip(lang, &q(2, 1));
            assert!(t.contains(env!("CARGO_PKG_VERSION")), "{t}");
            assert!(t.contains(&i18n::queue_summary(lang, 2, 1)), "{t}");
            let huge = tooltip(lang, &q(usize::MAX, usize::MAX));
            assert!(huge.encode_utf16().count() <= TOOLTIP_MAX, "{huge}");
        }
    }

    #[test]
    fn icon_colors_follow_state_and_theme() {
        let dark = Theme::of(ThemeId::DefaultDark);
        assert_eq!(
            icon_colors(&dark, TrayState::Recording),
            (dark.surface.to_array(), dark.recording.to_array())
        );
        assert_ne!(
            icon_colors(&dark, TrayState::Normal),
            icon_colors(&dark, TrayState::Error)
        );
        // Another theme with the same state must redraw the icon.
        let other = Theme {
            surface: dark.background,
            ..dark
        };
        assert_ne!(
            icon_colors(&dark, TrayState::Normal),
            icon_colors(&other, TrayState::Normal)
        );
    }

    #[test]
    fn attention_dots_differ_in_every_theme() {
        for id in ThemeId::ALL {
            let t = Theme::of(id);
            let dots: Vec<_> = [TrayState::Processing, TrayState::Warning, TrayState::Error]
                .into_iter()
                .map(|s| icon_colors(&t, s).1)
                .collect();
            assert!(
                dots[0] != dots[1] && dots[1] != dots[2] && dots[0] != dots[2],
                "{id:?}"
            );
        }
    }

    #[test]
    fn menu_ids_round_trip() {
        for id in MenuId::ALL {
            assert_eq!(MenuId::from_key(id.key()), Some(id));
        }
        assert_eq!(MenuId::from_key("unknown"), None);
    }
}
