//! The desktop app: startup wiring and the eframe `App` (UI thread).
//!
//! Threads: the UI thread (eframe, hotkey, Win32 window calls), the controller thread
//! (every recording decision), the pipeline host and the recorder. The UI only reads the
//! snapshot and turns `UiEvent`s into window calls; "egui draws, Win32 decides
//! visibility".

use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use scribehook_core::audio::capture::WasapiSource;
use scribehook_core::audio::recorder::spawn_recorder;
use scribehook_core::audio::watch::DeviceWatcher;
use scribehook_core::audio::{DeviceInfo, list_input_devices};
use scribehook_core::clock::SystemClock;
use scribehook_core::disk::{self, DiskStatus};
use scribehook_core::http_client::HttpContext;
use scribehook_core::jobs::store::JobStore;
use scribehook_core::logging::init_logging;
use scribehook_core::paths::{FsProbe, RealFsProbe, default_log_dir, default_work_dir};
use scribehook_core::pipeline::{QueueSummary, WorkerDeps};
use scribehook_core::secrets::{KeyringStore, SecretKey, SecretStore};
use scribehook_core::settings::{
    MainTab, MicGroup, Settings, SettingsError, ThemeChoice, ThemeId, WIN_MAIN, WIN_MISSING_MIC,
    WIN_WIDGET, WindowPlacement, load_or_recover, settings_path,
};
use scribehook_core::sink::SettingsSinkResolver;
use scribehook_core::transcribe::Transcriber;
use scribehook_core::transcribe::elevenlabs::{ElevenLabs, ElevenLabsConfig};
use scribehook_core::validate::{Problem, has_errors, validate};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, TrayIconEvent};

use crate::autostart;
use crate::controller::{Effect, Input};
use crate::hotkey::{HotkeyBinding, HotkeyIssue};
use crate::i18n::{self, Lang, T};
use crate::instance::{self, Instance, InstanceGuard};
use crate::notify::{self, Notice, Notifier};
use crate::panic;
use crate::runtime::control::{self, ControlDeps, ControlMsg, ControlThread, UiEvent};
use crate::runtime::pipeline_host::{HostDeps, MAX_WAIT, PipelineCommand, PipelineHost};
use crate::runtime::snapshot::{RecPhaseView, UiSnapshot};
use crate::runtime::test_transcription;
use crate::theme::{self, Theme};
use crate::tray::{self, MenuId, Tray};
use crate::ui::disk_blocked::{self, DiskBlockedAction};
use crate::ui::draft::{self, ApplyError};
use crate::ui::fonts::Fallbacks;
use crate::ui::main_window::{MainWindow, MoveState, WindowAction, WindowView};
use crate::ui::missing_mic::{self, MissingMicAction};
use crate::ui::quit::{self, QuitAsk};
use crate::ui::tab_status::StatusAction;
use crate::ui::widget;
use crate::win::main_pump::MainPump;
use crate::win::{self, Hwnd, placement, system_theme, widget as win_widget};

/// The root (settings) window's title; also used to find its HWND.
pub const ROOT_TITLE: &str = "ScribeHook";
/// The fixed titles the dialogs are found by (see [`Dialog`]).
const MISSING_MIC_FINDER: &str = "ScribeHook missing-microphone window";
const DISK_BLOCKED_FINDER: &str = "ScribeHook disk-blocked window";
/// Logical size of the root window.
const ROOT_SIZE: [f32; 2] = [720.0, 520.0];
/// Distance of the widget's default place from the work area's corner, in pixels.
const WIDGET_MARGIN: i32 = 16;
/// How long startup keeps repainting while it waits for eframe to show the root once
/// (eframe shows it after its first painted frame; only then can it be hidden for good).
const ROOT_SETTLE: Duration = Duration::from_secs(3);
/// How often Windows' light or dark mode is read while the theme follows it.
const THEME_POLL: Duration = Duration::from_secs(1);
/// How often the saved settings are checked again: a folder or a stored secret can
/// change outside the app.
const VALIDATE_EVERY: Duration = Duration::from_secs(5 * 60);

/// How often a queue move refused during a recording is tried again once the recorder
/// looks idle (the controller may still be finishing the job).
const MOVE_RETRY: Duration = Duration::from_secs(1);
/// How long quitting waits for queued notifications to be shown.
const NOTIFY_DRAIN: Duration = Duration::from_secs(2);
/// How often a running queue move is checked (the controller answers without a repaint).
const MOVE_POLL: Duration = Duration::from_millis(100);

/// A save that moves the queue to a new working folder first (§6.8a): the settings are
/// written only after the move succeeded.
enum Relocation {
    /// The new folder is being checked (a network drive is refused at once; whether it
    /// is writable is probed off the UI thread).
    Checking { to: PathBuf, usable: Receiver<bool> },
    /// The controller thread is moving the queue.
    Moving {
        to: PathBuf,
        reply: Receiver<std::io::Result<()>>,
    },
    /// Refused during a recording: tried again once the recorder is idle.
    AfterRecording { to: PathBuf, next_try: Instant },
}

impl Relocation {
    /// What the window shows.
    fn state(&self) -> MoveState {
        match self {
            Relocation::Checking { .. } | Relocation::Moving { .. } => MoveState::Moving,
            Relocation::AfterRecording { .. } => MoveState::AfterRecording,
        }
    }
}

/// The widget's egui viewport.
fn widget_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("scribehook-widget")
}

/// The missing-microphone window's egui viewport.
fn missing_mic_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("scribehook-missing-mic")
}

/// The disk-blocked window's egui viewport.
fn disk_blocked_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("scribehook-disk-blocked")
}

/// A dialog window and what it shows; declared every pass while it is open (a viewport
/// that is not declared is closed by egui). Until its window is found it is titled with
/// a fixed name (`finder`), which is how it is found; then with its translated caption.
struct Dialog<C> {
    /// What the window shows.
    content: C,
    /// Its window, once found.
    hwnd: Option<Hwnd>,
    /// Bring it to the front on the next pass (the hotkey asked for it again).
    focus: bool,
}

impl<C> Dialog<C> {
    fn new(content: C) -> Self {
        Self {
            content,
            hwnd: None,
            focus: false,
        }
    }

    /// The title to declare: the fixed `finder` until the window is found, then `title`.
    fn title<'a>(&self, finder: &'a str, title: &'a str) -> &'a str {
        if self.hwnd.is_some() { title } else { finder }
    }

    /// Finds the window by `finder` once, gives it its caption `title` and shows it
    /// without taking focus (the user may be typing elsewhere); later brings it to the
    /// front when asked.
    fn place(
        &mut self,
        ctx: &egui::Context,
        finder: &str,
        title: &str,
        saved: Option<&WindowPlacement>,
    ) {
        if self.hwnd.is_none() {
            self.hwnd = win::find_own_window(finder);
            match self.hwnd {
                Some(h) => {
                    // Before it is shown; egui sets the same from the next pass on.
                    win::set_title(h, title);
                    // Dialogs have a fixed size: only their place comes back; Windows'
                    // own place when the saved one no longer fits.
                    placement::restore_window(h, saved, false, |cur| cur);
                    win::show_no_activate(h);
                }
                // The window is created during this pass: look again in the next one.
                None => ctx.request_repaint(),
            }
        }
        if self.focus
            && let Some(h) = self.hwnd
        {
            win::bring_to_front(h);
            self.focus = false;
        }
    }
}

/// The theme `choice` gives now (reads Windows' light or dark mode).
fn current_theme(choice: ThemeChoice) -> ThemeId {
    theme::resolve(choice, system_theme::system_prefers_dark())
}

/// The builder of a dialog viewport: hidden until the app shows it, not activated.
fn dialog_builder(title: &str, size: [f32; 2]) -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(false)
        .with_active(false)
        .with_visible(false)
}

/// Builds the transcriber from the settings and the stored API key (an empty key fails
/// every job with a configuration error, shown as a problem).
pub fn transcriber(s: &Settings, secrets: &dyn SecretStore) -> Arc<dyn Transcriber> {
    let key = stored_api_key(secrets).unwrap_or_default();
    Arc::new(ElevenLabs::with_http(
        ElevenLabsConfig::from_settings(s, key),
        http(),
    ))
}

/// The HTTP clients (one connection pool per redirect policy) and the clock every
/// request of the app shares.
pub fn http() -> &'static HttpContext {
    static HTTP: OnceLock<HttpContext> = OnceLock::new();
    HTTP.get_or_init(HttpContext::system)
}

/// The stored ElevenLabs API key, if one is stored and readable and not empty.
pub fn stored_api_key(secrets: &dyn SecretStore) -> Option<String> {
    secrets
        .get(&SecretKey::ElevenLabsApiKey)
        .ok()
        .flatten()
        .filter(|k| !k.is_empty())
}

/// Whether the queue may move to `to`: not a network drive, and writable. The check of
/// the path as written runs here (no file access); following it through a `subst`
/// drive or a junction and the writability probe, which can block for a network
/// timeout, on a thread of its own. The answer comes on the returned channel.
fn check_queue_folder(to: PathBuf, fs: Arc<dyn FsProbe + Send + Sync>) -> Receiver<bool> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    if fs.is_network(&to) {
        let _ = tx.send(false);
        return rx;
    }
    let spawned = std::thread::Builder::new()
        .name("folder-check".into())
        .spawn(move || {
            let _ = tx.send(!fs.leads_to_network(&to) && fs.is_writable(&to));
        });
    if let Err(e) = spawned {
        // The sender went with the closure: the channel reads as disconnected, which
        // refuses the folder.
        tracing::warn!(kind = ?e.kind(), "folder check not started");
    }
    rx
}

/// Whether `a` and `b` are the same folder. Runs on the UI thread, so a folder on a
/// network drive is compared as spelled: resolving it can block for a network timeout.
fn same_folder(a: &Path, b: &Path) -> bool {
    use scribehook_core::paths;
    if RealFsProbe.is_network(a) || RealFsProbe.is_network(b) {
        paths::same_dir_as_spelled(a, b)
    } else {
        paths::same_dir(a, b)
    }
}

/// The settings at startup and how far they can be trusted.
struct ReadSettings {
    settings: Settings,
    /// Why a save must not write over the file: it exists but cannot be read, or a
    /// newer version wrote it. `None` when saving is safe (a JSON error is safe too:
    /// `load_or_recover` moved that file aside).
    save_refusal: Option<T>,
    /// False when defaults stand in for some or all of the settings: they must not
    /// change anything outside the app (the start-with-Windows entry).
    trusted: bool,
    /// What to tell the user about the file once notices can be shown.
    notice: Option<Notice>,
}

/// Reads the settings at `path`, or defaults when they cannot be read.
fn read_settings(path: &Path) -> ReadSettings {
    match load_or_recover(path) {
        Ok(loaded) => {
            if loaded.moved_aside.is_some() {
                tracing::warn!("settings were not readable; moved aside, defaults used");
            }
            if !loaded.skipped.is_empty() {
                // Setting names such as `quality`, never their values.
                tracing::warn!(skipped = ?loaded.skipped, "settings not understood; defaults used for them");
            }
            if let Some(version) = loaded.newer {
                tracing::warn!(
                    version,
                    "settings written by a newer version; not saved over"
                );
            }
            let notice = if loaded.newer.is_some() {
                Some(Notice::SettingsNewer)
            } else if loaded.moved_aside.is_some() {
                Some(Notice::SettingsRecovered)
            } else if !loaded.skipped.is_empty() {
                Some(Notice::SettingsPartlyRead)
            } else {
                None
            };
            ReadSettings {
                // Defaults stand in for the moved-aside file, or for skipped values.
                trusted: loaded.moved_aside.is_none() && loaded.skipped.is_empty(),
                save_refusal: loaded.newer.map(|_| T::SettingsNewer),
                notice,
                settings: loaded.settings,
            }
        }
        Err(e) => {
            // Never the file's text: a JSON error can quote it.
            let save_refusal = match &e {
                SettingsError::Io(e) => {
                    tracing::error!(kind = ?e.kind(), "settings unreadable; using defaults");
                    Some(T::SettingsUnreadable)
                }
                SettingsError::Json(e) => {
                    tracing::error!(
                        line = e.line(),
                        column = e.column(),
                        "settings are not valid JSON; using defaults"
                    );
                    None
                }
            };
            ReadSettings {
                settings: Settings::default(),
                save_refusal,
                trusted: false,
                notice: None,
            }
        }
    }
}

/// Runs the app; returns the process exit code: 0, or 1 when no working folder (not
/// even the default one) can be used or the window system fails.
pub fn run() -> i32 {
    // First of all: a second instance only wakes the first one, and writes no log.
    let instance = match instance::acquire() {
        Instance::First(guard) => guard,
        Instance::Second => {
            instance::signal_first();
            return 0;
        }
    };
    // Without a file log the app still works.
    let log_guard: Option<LogGuard> = init_logging(&default_log_dir())
        .ok()
        .map(|g| Box::new(g) as LogGuard);
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting");
    panic::install();
    // Only the first instance gets here, so no transcription test is running.
    let removed = test_transcription::remove_leftovers(&std::env::temp_dir());
    if removed > 0 {
        tracing::info!(removed, "leftover test recordings deleted");
    }
    let path = settings_path();
    let ReadSettings {
        settings,
        save_refusal,
        trusted: settings_read,
        notice,
    } = read_settings(&path);
    // Told once the notifier runs.
    let mut notices: Vec<Notice> = notice.into_iter().collect();
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringStore::new());
    let problems = validate(&settings, secrets.as_ref(), &RealFsProbe);
    // One store for the pipeline, one for the controller's new jobs, on the same root.
    // An unusable configured folder falls back to the default one; `validate` already
    // lists the problem, so the window opens and shows it.
    let open_both =
        |dir: &Path| Ok::<_, std::io::Error>((JobStore::open(dir)?, JobStore::open(dir)?));
    let stores = open_both(&settings.effective_work_dir()).or_else(|e| {
        tracing::error!(kind = ?e.kind(), "working folder unusable; trying the default one");
        notices.push(Notice::WorkDirFallback);
        open_both(&default_work_dir())
    });
    let (store, store_again) = match stores {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(kind = ?e.kind(), "default working folder unusable");
            return 1;
        }
    };

    let control_channel = control::channel();
    let to_control = control_channel.0.clone();
    let (events, events_rx) = tokio::sync::mpsc::unbounded_channel();
    let pipeline = PipelineHost::spawn(
        HostDeps {
            worker: WorkerDeps {
                store,
                transcriber: transcriber(&settings, secrets.as_ref()),
                sinks: Arc::new(SettingsSinkResolver::new(
                    path.clone(),
                    secrets.clone(),
                    http().clone(),
                )),
                source: settings.source.clone(),
                // Set by the host from `archive`.
                archive_root: None,
                clock: Arc::new(SystemClock),
                events,
            },
            events: events_rx,
            archive: settings.archive.clone(),
            max_wait: MAX_WAIT,
            destinations: settings.destinations.iter().map(|d| d.id.clone()).collect(),
        },
        move |status| {
            let _ = to_control.send(ControlMsg::Pipeline(status));
        },
    );

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ROOT_TITLE)
            .with_inner_size(ROOT_SIZE)
            .with_visible(false),
        ..Default::default()
    };
    let result = eframe::run_native(
        ROOT_TITLE,
        options,
        Box::new(move |cc| {
            Ok(Box::new(App::new(
                &cc.egui_ctx,
                Startup {
                    settings,
                    problems,
                    secrets,
                    settings_path: path,
                    save_refusal,
                    store: store_again,
                    pipeline,
                    control_channel,
                    log_guard,
                    notices,
                    instance,
                    settings_read,
                    root_hwnd: win::from_window_handle(cc),
                },
            )))
        }),
    );
    if let Err(e) = result {
        tracing::error!(error = ?e, "window system failed");
        return 1;
    }
    0
}

/// The log writer's guard: dropping it flushes the file log.
type LogGuard = Box<dyn Any>;

/// What `run` prepared before the event loop exists.
struct Startup {
    settings: Settings,
    problems: Vec<Problem>,
    /// Where secrets live (Credential Manager).
    secrets: Arc<dyn SecretStore>,
    /// The settings file.
    settings_path: PathBuf,
    /// Why saving over the settings file is not safe; `None` when it is.
    save_refusal: Option<T>,
    store: JobStore,
    pipeline: PipelineHost,
    control_channel: (Sender<ControlMsg>, Receiver<ControlMsg>),
    log_guard: Option<LogGuard>,
    /// What happened before the window system existed (recovered settings, a fallback
    /// working folder), shown as notices once it does.
    notices: Vec<Notice>,
    /// This is the only instance while it is held.
    instance: InstanceGuard,
    /// The settings came from the file (not defaults standing in for an unreadable one).
    settings_read: bool,
    /// The root window, from eframe.
    root_hwnd: Option<Hwnd>,
}

/// The UI thread's state. `lang` and `hotkey_error` live here, not in the snapshot: the
/// widget, the tray and notices render on this thread, and the controller needs neither.
struct App {
    lang: Lang,
    theme: Theme,
    /// The theme in use (one of the choice's pair while following the system).
    theme_id: ThemeId,
    /// When Windows' light or dark mode is read next.
    next_theme_poll: Instant,
    snapshot: Arc<RwLock<UiSnapshot>>,
    to_control: Sender<ControlMsg>,
    ui_events: Receiver<UiEvent>,
    control: Option<ControlThread>,
    pipeline: Option<PipelineHost>,
    hotkey: Option<HotkeyBinding>,
    hotkey_error: Option<HotkeyIssue>,
    /// Held so device changes keep arriving.
    _watcher: Option<DeviceWatcher>,
    /// `None` if the shell refused the icon (the app still works by hotkey).
    tray: Option<Tray>,
    /// Shows notifications (`None`: its thread did not start; notices are only logged).
    notifier: Option<Notifier>,
    /// Held for the life of the process (the OS releases it on exit).
    _instance: InstanceGuard,
    /// Tray commands handled on this thread (folders, windows, retry).
    tray_actions: Receiver<MenuId>,
    /// Keeps `logic` running while every window is hidden.
    _pump: Option<MainPump>,
    /// Dropped (flushing the log) just before the process exits.
    log_guard: Option<LogGuard>,
    widget: Option<Hwnd>,
    /// Show the widget as soon as its window exists.
    widget_pending_show: bool,
    /// Keep the root window shown once eframe has shown it (it always does, once).
    show_root: bool,
    /// Until when startup waits for eframe's one show of the root; `None` once settled.
    root_settle_until: Option<Instant>,
    /// The root window's handle once found.
    root_hwnd: Option<Hwnd>,
    /// The root window was visible in the previous pass.
    root_shown: bool,
    /// The main window (drawn in the root viewport).
    main: MainWindow,
    /// Fonts loaded for the scripts the shown names and transcripts use.
    fonts: Fallbacks,
    secrets: Arc<dyn SecretStore>,
    settings_path: PathBuf,
    /// Why saving over the settings file is not safe (see `ReadSettings::save_refusal`).
    save_refusal: Option<T>,
    /// A save waiting for the queue to move.
    relocation: Option<Relocation>,
    /// The queue moved but the settings were not written: the window keeps the change
    /// unsaved until a save succeeds (a Revert then moves the queue back).
    unsaved_move: bool,
    /// The missing-microphone window, while open: the connected devices and their groups.
    missing_mic: Option<Dialog<Vec<(DeviceInfo, MicGroup)>>>,
    /// The disk-blocked window, while open: free space and the block value.
    disk_blocked: Option<Dialog<(u64, u64)>>,
    /// The question before quitting, while it is shown.
    quit_ask: Option<QuitAsk>,
    /// Quit once the running queue move has answered (the controller thread is busy
    /// with it).
    quit_after_move: bool,
    /// Where the remembered windows are; saved when they stop moving.
    placements: placement::Tracker,
    /// The main window was put at its saved place (its position is tracked from then).
    root_placed: bool,
    /// The tab last seen, to notice a change of tab (saved with the placements).
    last_tab: MainTab,
    /// The result of the running check of the saved settings.
    validation: Option<crossbeam_channel::Receiver<Vec<Problem>>>,
    /// When the saved settings are checked next.
    next_validation: Instant,
}

impl App {
    fn new(ctx: &egui::Context, s: Startup) -> Self {
        let theme_id = current_theme(s.settings.theme);
        let theme = Theme::of(theme_id);
        theme.apply(ctx);
        let lang = i18n::resolve_ui(&s.settings.ui_language);
        let to_control = s.control_channel.0.clone();

        // The hotkey is registered on this (UI) thread; its handler runs here too, and
        // reacts only to the shortcut currently registered.
        let (hotkey, hotkey_error) = match HotkeyBinding::new() {
            Ok(mut h) => {
                let issue = h.rebind(&s.settings.hotkey).err();
                (Some(h), issue)
            }
            Err(issue) => (None, Some(issue)),
        };
        if let Some(h) = &hotkey {
            let (tx, current) = (to_control.clone(), h.current_id());
            GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                if e.state == HotKeyState::Pressed && e.id == current.load(Ordering::Relaxed) {
                    let _ = tx.send(ControlMsg::Input(Input::Hotkey));
                }
            }));
        }

        let (dev_tx, dev_rx) = crossbeam_channel::unbounded();
        let watcher = DeviceWatcher::start(dev_tx)
            .inspect_err(|e| tracing::warn!(error = ?e, "device changes not watched"))
            .ok();

        // Also fixes the entry after the exe was moved; never from stand-in defaults,
        // which would remove the user's entry.
        if s.settings_read {
            sync_autostart(s.settings.autostart);
        }
        let (tray, tray_tx, tray_actions) = start_tray(ctx, &theme, lang, &to_control);
        // A second start opens the main window, like a double-click on the tray icon.
        let activate_ctx = ctx.clone();
        s.instance.on_activate(move || {
            let _ = tray_tx.send(MenuId::Settings);
            activate_ctx.request_repaint();
        });
        let balloon = tray.as_ref().and_then(Tray::balloon_target);
        panic::arm(balloon, lang);
        let notifier = Notifier::spawn(balloon)
            .inspect_err(|e| tracing::error!(kind = ?e.kind(), "notifications unavailable"))
            .ok();

        let main_tab = s.settings.main_tab;
        let main = MainWindow::new(
            s.settings.clone(),
            s.problems.clone(),
            s.secrets.clone(),
            ctx,
        );

        let (ui_tx, ui_events) = crossbeam_channel::unbounded();
        let snapshot = Arc::new(RwLock::new(UiSnapshot::default()));
        // A shortcut that does not work is a problem too: without the window the user
        // would have no way to learn why nothing happens.
        let show_root =
            has_errors(&s.problems) || hotkey_error.is_some() || !s.settings.start_minimized;
        // Without a window, a notice tells the user the app runs and how to record.
        let mut notices = s.notices;
        notices.extend(notify::start_notice(show_root, &s.settings));
        let (ui_ctx, repaint_ctx) = (ctx.clone(), ctx.clone());
        let pipeline_tx = s.pipeline.sender();
        let control = ControlThread::spawn(
            ControlDeps {
                settings: s.settings,
                problems: s.problems,
                store: s.store,
                recorder: spawn_recorder(Box::new(WasapiSource::new())),
                device_changes: dev_rx,
                pipeline: pipeline_tx,
                clock: Arc::new(SystemClock),
                list_devices: list_input_devices,
                free_bytes: disk::free_bytes,
                snapshot: snapshot.clone(),
                ui: Box::new(move |e| {
                    let _ = ui_tx.send(e);
                    ui_ctx.request_repaint();
                }),
                repaint: Box::new(move || {
                    repaint_ctx.request_repaint();
                    repaint_ctx.request_repaint_of(widget_id());
                }),
            },
            s.control_channel,
        );
        let app = Self {
            lang,
            theme,
            snapshot,
            to_control,
            ui_events,
            control: Some(control),
            pipeline: Some(s.pipeline),
            hotkey,
            hotkey_error,
            _watcher: watcher,
            tray,
            notifier,
            _instance: s.instance,
            tray_actions,
            _pump: MainPump::start(ctx),
            log_guard: s.log_guard,
            widget: None,
            widget_pending_show: false,
            show_root,
            root_settle_until: Some(Instant::now() + ROOT_SETTLE),
            root_hwnd: s.root_hwnd,
            root_shown: false,
            main,
            fonts: Fallbacks::default(),
            secrets: s.secrets,
            settings_path: s.settings_path,
            save_refusal: s.save_refusal,
            relocation: None,
            unsaved_move: false,
            missing_mic: None,
            disk_blocked: None,
            quit_ask: None,
            quit_after_move: false,
            placements: placement::Tracker::default(),
            root_placed: false,
            last_tab: main_tab,
            validation: None,
            next_validation: Instant::now() + VALIDATE_EVERY,
            theme_id,
            next_theme_poll: Instant::now() + THEME_POLL,
        };
        for n in notices {
            app.notify(n);
        }
        app
    }

    /// Shows `n` as a notification, if the user wants this kind.
    fn notify(&self, n: Notice) {
        let base = self.main.draft.base();
        if !notify::should_show(&n, base.notify_on_success) {
            return;
        }
        match &self.notifier {
            Some(notifier) => notifier.show(n, self.lang, base.archive.root()),
            None => tracing::info!(notice = n.name(), "notification not shown"),
        }
    }

    /// Declares the widget viewport (every pass, or egui closes it).
    fn declare_widget(&self, ctx: &egui::Context) {
        let snapshot = self.snapshot.clone();
        let (lang, theme) = (self.lang, self.theme);
        let short_names = self.main.draft.base().short_device_names;
        let tx = self.to_control.clone();
        ctx.show_viewport_deferred(
            widget_id(),
            egui::ViewportBuilder::default()
                .with_title(widget::TITLE)
                .with_inner_size(widget::SIZE)
                .with_decorations(false)
                .with_resizable(false)
                .with_window_level(egui::WindowLevel::AlwaysOnTop)
                .with_taskbar(false)
                .with_active(false)
                .with_visible(false),
            move |ui, _class| {
                let phase = snapshot.read().map(|s| s.phase.clone()).unwrap_or_default();
                if let Some(input) = widget::draw(ui, &phase, short_names, lang, &theme) {
                    let _ = tx.send(ControlMsg::Input(input));
                }
            },
        );
    }

    /// Finds and prepares the widget window once it exists, at its saved or default place.
    fn find_widget(&mut self) {
        if self.widget.is_some() {
            return;
        }
        let Some(h) = win::find_own_window(widget::TITLE) else {
            return;
        };
        win_widget::prepare_widget(h, self.theme.widget_alpha);
        let saved = self.main.draft.base().windows.get(WIN_WIDGET).cloned();
        self.place_widget(h, saved.as_ref());
        self.widget = Some(h);
    }

    /// Notices the main window being hidden or minimised (by Windows or by the app) and
    /// stops what only runs while it is seen.
    fn track_root_visibility(&mut self) {
        let shown = self.root().is_some_and(win::is_shown);
        if self.root_shown && !shown {
            self.note_root_hidden();
        }
        self.root_shown = shown;
    }

    /// The main window went out of sight: stop what only runs while it is seen.
    fn note_root_hidden(&mut self) {
        self.main.on_hide();
        self.root_shown = false;
    }

    /// ✕ on the main window: to the tray when the user chose so and there is a tray to
    /// come back from, otherwise a quit.
    fn on_close(&mut self) {
        if self.main.draft.base().close_to_tray && self.tray.is_some() {
            // Save now: the app may stay in the tray for days.
            self.flush_placements();
            if let Some(h) = self.root() {
                win::hide(h);
            }
            // A question left open would come back stale with the window.
            self.quit_ask = None;
            // Not left to the visibility poll: it needs a pass, which a hidden window
            // may not get.
            self.note_root_hidden();
        } else {
            self.request_quit();
        }
    }

    /// A quit was asked for (tray Quit, or ✕ without close-to-tray): at once when nothing
    /// would be interrupted, otherwise after a question in the main window. A running
    /// transcription test is not work: quitting discards it.
    fn request_quit(&mut self) {
        if self.move_running() {
            // The window shows the move running; the quit follows its answer.
            self.quit_after_move = true;
            self.open_main_window(None);
            return;
        }
        let (pending, recording) = self
            .snapshot
            .read()
            .map(|s| (s.queue.pending, !s.phase.is_quiet()))
            .unwrap_or_default();
        let unsaved = self.main.draft.is_dirty() || self.unsaved_move;
        match quit::ask(pending, recording, unsaved) {
            None => self.quit_now(),
            Some(ask) => {
                self.quit_ask = Some(ask);
                self.open_main_window(None);
            }
        }
    }

    /// Quits: the controller stops a recording (it is kept and queued) and answers with
    /// `Effect::Exit`, which runs [`Self::quit`].
    fn quit_now(&self) {
        // Fails only once the controller has ended, which quits anyway.
        let _ = self.to_control.send(ControlMsg::Input(Input::Quit));
    }

    /// Shows the main window in front, on `tab` (`None`: the tab it was on).
    fn open_main_window(&mut self, tab: Option<MainTab>) {
        if let Some(tab) = tab {
            self.main.tab = tab;
        }
        // Still settling at startup: the window stays shown instead of being hidden.
        self.show_root = true;
        // What the window shows should be current.
        self.start_validation();
        if let Some(h) = self.root() {
            win::bring_to_front(h);
        }
    }

    /// Saves the main window's draft. A new working folder is moved to first (the save
    /// completes in [`Self::poll_relocation`]); the network-drive ban and a folder that
    /// cannot be written stop it before anything moves.
    fn save_settings(&mut self, ctx: &egui::Context) {
        if let Some(refusal) = self.save_refusal {
            self.main.save_error = Some(refusal);
            return;
        }
        if self.relocation.is_some() {
            return;
        }
        let to = self.main.draft.settings.effective_work_dir();
        // Against the folder the queue runs from, not the saved one: they differ after a
        // startup fallback or a move whose settings were not written.
        if same_folder(&to, &self.queue_root()) {
            self.finish_save(ctx);
            return;
        }
        // Checked here as well as by the live validation, whose result may lag the last
        // edit: a queue must never move to a network drive or an unwritable folder. The
        // answer is taken in `poll_relocation`.
        let usable = check_queue_folder(to.clone(), Arc::new(RealFsProbe));
        self.relocation = Some(Relocation::Checking { to, usable });
        ctx.request_repaint();
    }

    /// The new folder `to` was refused: the save stops, unless it is the saved folder.
    fn folder_refused(&mut self, ctx: &egui::Context, to: &Path) {
        if same_folder(to, &self.main.draft.base().effective_work_dir()) {
            // The saved folder is unusable and unchanged: save the rest, the queue stays
            // where it runs (the problem list says why).
            self.finish_save(ctx);
        } else {
            self.main.save_error = Some(T::WorkDirRejected);
        }
    }

    /// A move is being checked or run: a quit waits for its answer.
    fn move_running(&self) -> bool {
        matches!(
            self.relocation,
            Some(Relocation::Checking { .. } | Relocation::Moving { .. })
        )
    }

    /// The folder the queue runs from (the saved one until the pipeline first reports).
    fn queue_root(&self) -> PathBuf {
        self.snapshot
            .read()
            .ok()
            .and_then(|s| s.store_root.clone())
            .unwrap_or_else(|| self.main.draft.base().effective_work_dir())
    }

    /// Asks the controller thread to move the queue to `to`.
    fn start_move(&mut self, to: PathBuf) {
        let (reply, answer) = crossbeam_channel::bounded(1);
        let msg = ControlMsg::Relocate {
            to: to.clone(),
            reply,
        };
        // Fails only once the controller has ended (quitting).
        if self.to_control.send(msg).is_ok() {
            self.relocation = Some(Relocation::Moving { to, reply: answer });
        }
    }

    /// Follows a queue move: saves once it succeeded, waits for the end of a recording
    /// that refused it, and keeps the draft unsaved when it failed.
    fn poll_relocation(&mut self, ctx: &egui::Context) {
        match self.relocation.take() {
            None => {}
            Some(Relocation::Checking { to, usable }) => match usable.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(MOVE_POLL);
                    self.relocation = Some(Relocation::Checking { to, usable });
                }
                Ok(true) => self.start_move(to),
                Ok(false) | Err(TryRecvError::Disconnected) => self.folder_refused(ctx, &to),
            },
            Some(Relocation::Moving { to, reply }) => match reply.try_recv() {
                Err(TryRecvError::Empty) => {
                    ctx.request_repaint_after(MOVE_POLL);
                    self.relocation = Some(Relocation::Moving { to, reply });
                }
                Ok(Ok(())) => {
                    // Until the settings say so, the window shows the move as unsaved.
                    self.unsaved_move = true;
                    self.finish_save(ctx);
                }
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::ResourceBusy => {
                    let next_try = Instant::now() + MOVE_RETRY;
                    self.relocation = Some(Relocation::AfterRecording { to, next_try });
                }
                Ok(Err(e)) => {
                    tracing::warn!(kind = ?e.kind(), "queue not moved; settings not saved");
                    self.main.save_error = Some(T::MoveFailed);
                }
                // The controller has ended: the app is quitting.
                Err(TryRecvError::Disconnected) => {}
            },
            Some(Relocation::AfterRecording { to, next_try }) => {
                // The controller accepts a move once nothing is recorded.
                let idle = self.snapshot.read().is_ok_and(|s| s.phase.is_quiet());
                if idle && Instant::now() >= next_try {
                    self.start_move(to);
                } else {
                    ctx.request_repaint_after(MOVE_RETRY);
                    self.relocation = Some(Relocation::AfterRecording { to, next_try });
                }
            }
        }
    }

    /// Writes the draft and applies what changed without a restart (§6.6): the
    /// controller and pipeline get the new settings, the shortcut is rebound and the
    /// language switched here.
    fn finish_save(&mut self, ctx: &egui::Context) {
        let draft = &mut self.main.draft;
        draft.settings.main_tab = self.main.tab;
        let applied = draft::changes(draft);
        let result = draft::apply(draft, self.secrets.as_ref(), &self.settings_path);
        self.main.secrets_written();
        match result {
            Ok(_) => {
                self.main.save_error = None;
                // The tab was saved along: no placement save just for it.
                self.last_tab = self.main.tab;
            }
            Err(ApplyError::Cleanup(_)) => {
                tracing::warn!("settings saved; a removed secret was not deleted");
                self.main.save_error = Some(T::SaveCleanupFailed);
            }
            Err(e) => {
                let (text, kind) = match e {
                    ApplyError::Secret(_) => (T::SaveFailedSecret, "secret"),
                    _ => (T::SaveFailedFile, "file"),
                };
                tracing::error!(kind, "settings not saved");
                self.main.save_error = Some(text);
                return;
            }
        }
        // Reuse the live result when it is current. Otherwise the problems shown stand
        // in until a check on its own thread answers (below): validating reads Credential
        // Manager and probes folders, which may stall the UI thread.
        let (problems, recheck) = match self.main.fresh_problems() {
            Some(p) => (p.to_vec(), false),
            None => (self.main.problems().to_vec(), true),
        };
        self.main.draft.mark_saved();
        self.unsaved_move = false;
        self.main.set_problems(problems.clone());
        // A check started before the save would bring back the old settings' result.
        self.validation = None;
        self.next_validation = Instant::now() + VALIDATE_EVERY;
        if recheck {
            self.start_validation();
        }
        let saved = self.main.draft.settings.clone();
        if applied.hotkey
            && let Some(h) = self.hotkey.as_mut()
        {
            self.hotkey_error = h.rebind(&saved.hotkey).err();
        }
        if applied.language {
            self.lang = i18n::resolve_ui(&saved.ui_language);
            panic::set_lang(self.lang);
            ctx.request_repaint_of(widget_id());
        }
        if applied.theme {
            self.set_theme(ctx, current_theme(saved.theme));
        }
        // The settings are saved either way; the window says the Run key did not follow
        // (unless it already reports a cleanup failure). The next start tries again.
        if applied.autostart && !sync_autostart(saved.autostart) && self.main.save_error.is_none() {
            self.main.save_error = Some(T::AutostartFailed);
        }
        tracing::info!(?applied, "settings saved");
        // Fails only once the controller has ended (quitting).
        let _ = self.to_control.send(ControlMsg::Settings {
            transcriber: transcriber(&saved, self.secrets.as_ref()),
            archive: saved.archive.clone(),
            problems,
            transcription_changed: applied.transcription,
            settings: Box::new(saved),
        });
    }

    /// Runs a Status tab request (the same paths as the tray's).
    fn on_status_action(&mut self, a: StatusAction) {
        match a {
            StatusAction::Retry(None) => self.on_tray_action(MenuId::RetryAll),
            StatusAction::Retry(id) => self.send_pipeline(PipelineCommand::RetryFailed(id)),
            StatusAction::DeleteFailed(id) => self.send_pipeline(PipelineCommand::DeleteFailed(id)),
            StatusAction::OpenQueueFolder => self.on_tray_action(MenuId::OpenQueueFolder),
            StatusAction::OpenLog => self.on_tray_action(MenuId::OpenLog),
        }
    }

    /// Sends `cmd` to the pipeline host (ignored once it has stopped).
    fn send_pipeline(&self, cmd: PipelineCommand) {
        if let Some(p) = &self.pipeline {
            p.send(cmd);
        }
    }

    /// Runs a tray command that stays on this thread.
    fn on_tray_action(&mut self, id: MenuId) {
        match id {
            MenuId::Settings => self.open_main_window(None),
            MenuId::RetryAll => self.send_pipeline(PipelineCommand::RetryFailed(None)),
            MenuId::OpenQueueFolder => win::open_folder(&self.queue_root()),
            MenuId::OpenLog => win::open_folder(&default_log_dir()),
            MenuId::ResetWidget => {
                if let Some(h) = self.widget {
                    self.place_widget(h, None);
                }
                self.persist_saved(|s| {
                    s.windows.remove(WIN_WIDGET);
                });
            }
            MenuId::Quit => self.request_quit(),
            // Sent to the controller by the menu handler.
            MenuId::RecordStop => {}
        }
    }

    /// Draws the open dialog windows and runs what the user chose in them.
    fn draw_dialogs(&mut self, ctx: &egui::Context) {
        let (lang, theme) = (self.lang, self.theme);
        let short_names = self.main.draft.base().short_device_names;
        let mic_title = i18n::t(lang, T::MissingMicTitle);
        let disk_title = i18n::t(lang, T::DiskBlockedTitle);
        if let Some(d) = &self.missing_mic {
            let builder = dialog_builder(d.title(MISSING_MIC_FINDER, mic_title), missing_mic::SIZE);
            let action = ctx.show_viewport_immediate(missing_mic_id(), builder, |ui, _| {
                missing_mic::draw(ui, &d.content, short_names, lang, &theme)
            });
            match action {
                Some(MissingMicAction::OpenSettings) => {
                    self.close_missing_mic();
                    self.open_main_window(Some(MainTab::Microphones));
                }
                Some(MissingMicAction::Close) => self.close_missing_mic(),
                None => {}
            }
        }
        if let Some(d) = &mut self.missing_mic {
            let saved = self.main.draft.base().windows.get(WIN_MISSING_MIC).cloned();
            d.place(ctx, MISSING_MIC_FINDER, mic_title, saved.as_ref());
        }
        if let Some(d) = &self.disk_blocked {
            let (free, block) = d.content;
            let builder =
                dialog_builder(d.title(DISK_BLOCKED_FINDER, disk_title), disk_blocked::SIZE);
            let action = ctx.show_viewport_immediate(disk_blocked_id(), builder, |ui, _| {
                disk_blocked::draw(ui, free, block, lang)
            });
            match action {
                Some(DiskBlockedAction::OpenFolder) => self.on_tray_action(MenuId::OpenQueueFolder),
                Some(DiskBlockedAction::Close) => self.disk_blocked = None,
                None => {}
            }
        }
        if let Some(d) = &mut self.disk_blocked {
            d.place(ctx, DISK_BLOCKED_FINDER, disk_title, None);
        }
    }

    /// Forgets the missing-microphone window, saving where it was first (its window is
    /// gone afterwards).
    fn drop_missing_mic(&mut self) {
        self.flush_placements();
        // Its next window starts from what was saved, not from this one's last place.
        self.placements.forget(WIN_MISSING_MIC);
        self.missing_mic = None;
    }

    /// Puts the widget at `saved` when that still fits a monitor, otherwise in its
    /// default place (the primary work area's bottom-right corner), and tracks it from
    /// there.
    fn place_widget(&mut self, h: Hwnd, saved: Option<&WindowPlacement>) {
        placement::restore_window(h, saved, false, |cur| {
            let work = placement::primary_work_area();
            placement::widget_default(work, placement::size_of(cur), WIDGET_MARGIN)
        });
        // Its place is read only when a drag ends: the first drag must find it seen.
        self.placements.forget(WIN_WIDGET);
        if let Some(p) = placement::current_placement(h) {
            self.placements.observe(WIN_WIDGET, p, Instant::now());
        }
    }

    /// Puts the main window at its saved place and size once, when it first shows (it
    /// stays where eframe put it, on the primary monitor, when the saved place no longer
    /// fits a monitor). Tried again while its rect cannot be read (shown minimised).
    fn place_root(&mut self, h: Hwnd) {
        if self.root_placed {
            return;
        }
        let saved = self.main.draft.base().windows.get(WIN_MAIN).cloned();
        self.root_placed = placement::restore_window(h, saved.as_ref(), true, |cur| cur);
    }

    /// Notes and saves at once where the remembered windows are (a window about to hide
    /// or close, the app about to exit).
    fn flush_placements(&mut self) {
        self.observe_windows(Instant::now());
        self.save_placements(true);
    }

    /// Notes where the remembered windows are now (the widget only once a drag has
    /// ended) and any change of tab.
    fn observe_windows(&mut self, now: Instant) {
        // Taken even without a widget, or a stale flag would count as a move later.
        let drag_ended = win_widget::take_move_ended();
        if drag_ended
            && let Some(h) = self.widget
            && let Some(p) = placement::current_placement(h)
        {
            self.placements.observe(WIN_WIDGET, p, now);
        }
        if !self.root_placed
            && let Some(h) = self.root_hwnd
            && win::is_visible(h)
        {
            self.place_root(h);
        }
        if self.root_placed
            && let Some(h) = self.root_hwnd
            && let Some(p) = placement::current_placement(h)
        {
            self.placements.observe(WIN_MAIN, p, now);
        }
        if let Some(h) = self.missing_mic.as_ref().and_then(|d| d.hwnd)
            && let Some(p) = placement::current_placement(h)
        {
            self.placements.observe(WIN_MISSING_MIC, p, now);
        }
        if self.main.tab != self.last_tab {
            self.last_tab = self.main.tab;
            self.placements.mark_changed(now);
        }
    }

    /// Saves the window placements and the last tab once they have been still long
    /// enough, or at once with `flush`.
    fn save_placements(&mut self, flush: bool) {
        let Some(windows) = self.placements.take(Instant::now(), flush) else {
            return;
        };
        let tab = self.main.tab;
        let written = self.persist_saved(move |s| {
            s.windows.extend(windows.clone());
            s.main_tab = tab;
        });
        if !written {
            self.placements.retry();
        }
    }

    /// Writes `edit` through [`draft::persist_saved`] (never over a settings file that
    /// could not be read: then nothing is written and that is no failure). `false` when
    /// the write failed.
    fn persist_saved(&mut self, edit: impl Fn(&mut Settings)) -> bool {
        if self.save_refusal.is_some() {
            return true;
        }
        match draft::persist_saved(&mut self.main.draft, &self.settings_path, edit) {
            Ok(()) => true,
            Err(e) => {
                let kind = match &e {
                    SettingsError::Io(e) => Some(e.kind()),
                    SettingsError::Json(_) => None,
                };
                tracing::warn!(kind = ?kind, "window positions not saved");
                false
            }
        }
    }

    /// While the theme follows Windows' light or dark mode: switches when the mode
    /// changes (read at most once a [`THEME_POLL`]).
    fn follow_system_theme(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if now < self.next_theme_poll {
            return;
        }
        self.next_theme_poll = now + THEME_POLL;
        let choice = self.main.draft.base().theme;
        if matches!(choice, ThemeChoice::FollowSystem { .. }) {
            self.set_theme(ctx, current_theme(choice));
        }
    }

    /// Switches to theme `id`: the windows' style, the widget's opacity and its look; the
    /// tray follows at its next sync, which redraws when the colors differ.
    fn set_theme(&mut self, ctx: &egui::Context, id: ThemeId) {
        if id == self.theme_id {
            return;
        }
        self.theme_id = id;
        self.theme = Theme::of(id);
        self.theme.apply(ctx);
        if let Some(h) = self.widget {
            win_widget::set_alpha(h, self.theme.widget_alpha);
        }
        ctx.request_repaint_of(widget_id());
        ctx.request_repaint();
        tracing::info!(theme = ?id, "theme changed");
    }

    /// Checks the saved settings again on a thread of its own (validating reads
    /// Credential Manager and probes folders, which may stall); one check at a time.
    fn start_validation(&mut self) {
        if self.validation.is_some() {
            return;
        }
        self.next_validation = Instant::now() + VALIDATE_EVERY;
        let settings = self.main.draft.base().clone();
        let secrets = self.secrets.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("validate".into())
            .spawn(move || {
                let _ = tx.send(validate(&settings, secrets.as_ref(), &RealFsProbe));
            });
        match spawned {
            Ok(_) => self.validation = Some(rx),
            Err(e) => tracing::warn!(kind = ?e.kind(), "settings check not started"),
        }
    }

    /// Starts the periodic check when due, and takes its result once it is there.
    fn poll_validation(&mut self) {
        if Instant::now() >= self.next_validation {
            self.start_validation();
        }
        let Some(rx) = &self.validation else {
            return;
        };
        match rx.try_recv() {
            Ok(problems) => {
                self.validation = None;
                self.apply_problems(problems);
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {}
            Err(crossbeam_channel::TryRecvError::Disconnected) => self.validation = None,
        }
    }

    /// A new result for the saved settings: to the window (unless it shows the result
    /// of unsaved edits) and to the controller, which also puts it in the snapshot.
    fn apply_problems(&mut self, problems: Vec<Problem>) {
        let unchanged = self.snapshot.read().is_ok_and(|s| s.problems == problems);
        if unchanged {
            return;
        }
        tracing::info!(count = problems.len(), "settings problems changed");
        if !self.main.draft.is_dirty() {
            self.main.set_problems(problems.clone());
        }
        let _ = self.to_control.send(ControlMsg::Problems(problems));
    }

    /// Closes the missing-microphone window and tells the controller (every close path
    /// does, or the hotkey would only ever focus a window that is gone).
    fn close_missing_mic(&mut self) {
        self.drop_missing_mic();
        let _ = self
            .to_control
            .send(ControlMsg::Input(Input::MissingMicClosed));
    }

    /// Shows the current phase and queue in the tray (only what changed is touched).
    fn sync_tray(&mut self) {
        let Some(tray) = self.tray.as_mut() else {
            return;
        };
        let (phase, queue, testing, disk, overdue) = match self.snapshot.read() {
            Ok(s) => (
                s.phase.clone(),
                s.queue,
                s.testing,
                s.disk,
                s.overdue_failed,
            ),
            Err(_) => return,
        };
        let state = tray::tray_state(&phase, &queue, disk, overdue);
        tray.sync(
            &self.theme,
            tray::menu_model(self.lang, &phase, &queue, testing),
            state,
            tray::tooltip(self.lang, &queue),
        );
    }

    /// The root window: from eframe, else found once by its fixed title (finding it walks
    /// every top-level window).
    fn root(&mut self) -> Option<Hwnd> {
        if self.root_hwnd.is_none() {
            self.root_hwnd = win::find_own_window(ROOT_TITLE);
        }
        self.root_hwnd
    }

    /// Shows the widget, or as soon as its window exists.
    fn show_widget(&mut self, ctx: &egui::Context) {
        match self.widget {
            Some(h) => {
                self.widget_pending_show = false;
                win_widget::show(h);
                ctx.request_repaint_of(widget_id());
            }
            None => {
                self.widget_pending_show = true;
                ctx.request_repaint();
            }
        }
    }

    /// Startup: once eframe has shown the root (after its first painted frame), keep it
    /// or hide it. Decided by the window's state, not by counting passes, because eframe
    /// may run passes before it paints. Until then the root is cloaked, so eframe's show
    /// draws nothing: a start in the tray never flashes the window.
    fn settle_root(&mut self, ctx: &egui::Context) {
        let Some(until) = self.root_settle_until else {
            return;
        };
        let root = self.root();
        match root {
            Some(h) if win::is_visible(h) => {
                self.place_root(h);
                if self.show_root {
                    win::cloak(h, false);
                    win::bring_to_front(h);
                } else {
                    win::hide(h);
                    win::cloak(h, false);
                }
                self.root_settle_until = None;
            }
            _ if Instant::now() >= until => {
                tracing::warn!("main window was never shown at startup");
                if let Some(h) = root {
                    win::cloak(h, false);
                }
                self.root_settle_until = None;
            }
            Some(h) => {
                if !win::is_cloaked(h) {
                    win::cloak(h, true);
                }
                ctx.request_repaint();
            }
            None => ctx.request_repaint(),
        }
    }

    fn on_ui_event(&mut self, ctx: &egui::Context, e: UiEvent) {
        match e {
            UiEvent::Effect(Effect::ShowWidget) => self.show_widget(ctx),
            UiEvent::Effect(Effect::HideWidget) => {
                self.widget_pending_show = false;
                if let Some(h) = self.widget {
                    win_widget::hide(h);
                }
            }
            UiEvent::Effect(Effect::RepaintWidget) => ctx.request_repaint_of(widget_id()),
            UiEvent::Effect(Effect::OpenSettings { tab }) => self.open_main_window(Some(tab)),
            UiEvent::Effect(Effect::ShowMissingMic { connected }) => {
                self.missing_mic = Some(Dialog::new(connected));
                ctx.request_repaint();
            }
            UiEvent::Effect(Effect::FocusMissingMic) => {
                if let Some(d) = &mut self.missing_mic {
                    d.focus = true;
                    ctx.request_repaint();
                }
            }
            // The controller already counts it as closed.
            UiEvent::Effect(Effect::CloseMissingMic) => self.drop_missing_mic(),
            UiEvent::Effect(Effect::ShowDiskBlocked { free, block }) => {
                match &mut self.disk_blocked {
                    // Already open (the hotkey again): new numbers, and to the front.
                    Some(d) => {
                        d.content = (free, block);
                        d.focus = true;
                    }
                    None => self.disk_blocked = Some(Dialog::new((free, block))),
                }
                ctx.request_repaint();
            }
            UiEvent::Effect(Effect::Notify(n)) => self.notify(n.into()),
            UiEvent::Effect(Effect::Exit) => self.quit(),
            // The controller thread's own work: the UI never receives it.
            UiEvent::Effect(other) => {
                tracing::warn!(effect = %effect_name(&other), "effect not for the UI");
            }
            UiEvent::Queue(events) => {
                for n in events.iter().filter_map(Notice::from_worker) {
                    self.notify(n);
                }
            }
        }
    }

    /// The quit path; never returns. The controller has ended; this stops the pipeline,
    /// releases the hotkey and flushes the log, then exits the process directly, because
    /// eframe's own close path needs a visible frame. Remaining threads (recorder, device
    /// watcher) end with the process.
    fn quit(&mut self) -> ! {
        if let Some(c) = self.control.take() {
            c.join();
        }
        self.flush_placements();
        if let Some(p) = self.pipeline.take() {
            p.shutdown();
        }
        self.hotkey = None;
        // A notice of the last moments (a recording cut short) is shown before the tray,
        // its balloon fallback, goes.
        if let Some(n) = self.notifier.take() {
            n.shutdown(NOTIFY_DRAIN);
        }
        // process::exit skips destructors: without this the icon stays until hovered.
        self.tray = None;
        self._pump = None;
        tracing::info!("exiting");
        self.log_guard = None;
        std::process::exit(0);
    }
}

/// Makes the Run key start this exe with Windows (or not); false when that failed (logged
/// by kind, never the path).
fn sync_autostart(enabled: bool) -> bool {
    let result = match std::env::current_exe() {
        Ok(exe) => autostart::sync(enabled, &exe, &autostart::RegistryRunKey),
        // Removing the entry needs no path.
        Err(_) if !enabled => autostart::sync(false, Path::new(""), &autostart::RegistryRunKey),
        Err(e) => Err(e),
    };
    if let Err(e) = &result {
        tracing::warn!(kind = ?e.kind(), enabled, "start with Windows not updated");
    }
    result.is_ok()
}

/// Creates the tray icon and routes its events: Record/Stop goes to the controller, the
/// other commands (Quit included: it may ask first) and a double-click (open the main window) to the returned channel,
/// whose sender is returned too (for other UI-thread commands).
fn start_tray(
    ctx: &egui::Context,
    theme: &Theme,
    lang: Lang,
    to_control: &Sender<ControlMsg>,
) -> (Option<Tray>, Sender<MenuId>, Receiver<MenuId>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let commands = tx.clone();
    let (control, menu_tx, menu_ctx) = (to_control.clone(), tx.clone(), ctx.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        match MenuId::from_key(&e.id.0) {
            Some(MenuId::RecordStop) => {
                let _ = control.send(ControlMsg::Input(Input::Hotkey));
            }
            Some(id) => {
                let _ = menu_tx.send(id);
                menu_ctx.request_repaint();
            }
            None => {}
        }
    }) as Arc<dyn Fn(MenuEvent) + Send + Sync>));
    let icon_ctx = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if matches!(
            e,
            TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            }
        ) {
            let _ = tx.send(MenuId::Settings);
            icon_ctx.request_repaint();
        }
    }));
    let (phase, queue) = (RecPhaseView::Idle, QueueSummary::default());
    let tray = Tray::new(
        theme,
        tray::menu_model(lang, &phase, &queue, false),
        // Nothing checked yet: the first snapshot sync shows the startup checks.
        tray::tray_state(&phase, &queue, DiskStatus::Ok, 0),
        tray::tooltip(lang, &queue),
    )
    .inspect_err(|e| tracing::error!(error = ?e, "tray icon unavailable"))
    .ok();
    (tray, commands, rx)
}

/// The effect's variant name only: payloads (devices, notices) are not logged.
fn effect_name(e: &Effect) -> &'static str {
    match e {
        Effect::ShowWidget => "ShowWidget",
        Effect::HideWidget => "HideWidget",
        Effect::RepaintWidget => "RepaintWidget",
        Effect::Recorder(_) => "Recorder",
        Effect::CreateJob { .. } => "CreateJob",
        Effect::CompleteJob(_) => "CompleteJob",
        Effect::RemoveJob => "RemoveJob",
        Effect::ShowMissingMic { .. } => "ShowMissingMic",
        Effect::FocusMissingMic => "FocusMissingMic",
        Effect::CloseMissingMic => "CloseMissingMic",
        Effect::ShowDiskBlocked { .. } => "ShowDiskBlocked",
        Effect::OpenSettings { .. } => "OpenSettings",
        Effect::Notify(_) => "Notify",
        Effect::ListDevices => "ListDevices",
        Effect::CheckFreeSpace => "CheckFreeSpace",
        Effect::Exit => "Exit",
    }
}

impl App {
    /// Loads a font for any script the device names (the widget, the dialogs, the
    /// Microphones tab) or the main window's texts need. Here, not in `ui`: the widget
    /// shows a device name while the main window is hidden and `ui` does not run.
    fn cover_scripts(&mut self, ctx: &egui::Context) {
        let devices = self
            .snapshot
            .read()
            .map(|s| s.devices.iter().map(|d| d.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        let texts = devices
            .iter()
            .map(String::as_str)
            .chain(self.main.shown_texts());
        self.fonts.cover(ctx, texts);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.declare_widget(ctx);
        // The dialogs are drawn by `ui`, which eframe skips while the root is hidden (the
        // app in the tray): this asks for it, one pass at a time.
        if self.missing_mic.is_some() || self.disk_blocked.is_some() {
            ctx.send_viewport_cmd_to(
                egui::ViewportId::ROOT,
                egui::ViewportCommand::RequestPaintWhileHidden,
            );
        }
        self.find_widget();
        if self.widget_pending_show {
            self.show_widget(ctx);
        }
        self.settle_root(ctx);
        self.track_root_visibility();
        self.observe_windows(Instant::now());
        self.save_placements(false);
        self.follow_system_theme(ctx);
        self.poll_validation();
        self.poll_relocation(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.on_close();
        }
        if self.quit_after_move && !self.move_running() {
            self.quit_after_move = false;
            self.request_quit();
        }
        while let Ok(e) = self.ui_events.try_recv() {
            self.on_ui_event(ctx, e);
        }
        while let Ok(id) = self.tray_actions.try_recv() {
            self.on_tray_action(id);
        }
        self.sync_tray();
        self.cover_scripts(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Copies of only what the window draws, taken under a short read lock.
        let (queue, devices, recording, waiting, jobs, disk, disk_free) = self
            .snapshot
            .read()
            .map(|s| {
                let mut waiting = BTreeMap::new();
                for j in &s.jobs {
                    *waiting.entry(j.destination_id.clone()).or_insert(0) += 1;
                }
                let recording = s.phase != RecPhaseView::Idle;
                (
                    s.queue,
                    s.devices.clone(),
                    recording,
                    waiting,
                    s.jobs.clone(),
                    s.disk,
                    s.disk_free,
                )
            })
            .unwrap_or_default();
        let action = self.main.draw(
            ui,
            WindowView {
                lang: self.lang,
                theme: &self.theme,
                hotkey_issue: self.hotkey_error,
                shown: self.root_shown,
                recording,
                queue,
                devices: &devices,
                waiting: &waiting,
                to_control: &self.to_control,
                owner: self.root_hwnd,
                moving: self.relocation.as_ref().map(Relocation::state),
                jobs: &jobs,
                unsaved_move: self.unsaved_move,
                disk,
                disk_free,
            },
        );
        match action {
            Some(WindowAction::Save) => {
                let ctx = ui.ctx().clone();
                self.save_settings(&ctx);
            }
            Some(WindowAction::CancelMove) => {
                if matches!(self.relocation, Some(Relocation::AfterRecording { .. })) {
                    self.relocation = None;
                }
            }
            Some(WindowAction::Status(a)) => self.on_status_action(a),
            None => {}
        }
        if let Some(ask) = self.quit_ask {
            match quit::draw(ui, ask, self.lang) {
                Some(true) => {
                    self.quit_ask = None;
                    // A save started a queue move meanwhile: quit once it has answered.
                    if self.move_running() {
                        self.quit_after_move = true;
                    } else {
                        self.quit_now();
                    }
                }
                Some(false) => self.quit_ask = None,
                None => {}
            }
        }
        let ctx = ui.ctx().clone();
        self.draw_dialogs(&ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder probe that records where its writability check ran.
    struct Probe {
        network: bool,
        writable: bool,
        probed_on: std::sync::Mutex<Option<std::thread::ThreadId>>,
    }

    impl Probe {
        fn new(network: bool, writable: bool) -> Arc<Self> {
            Arc::new(Self {
                network,
                writable,
                probed_on: std::sync::Mutex::new(None),
            })
        }
    }

    impl FsProbe for Probe {
        fn is_network(&self, _: &Path) -> bool {
            self.network
        }
        fn leads_to_network(&self, _: &Path) -> bool {
            false
        }
        fn is_cloud_synced(&self, _: &Path) -> bool {
            false
        }
        fn is_writable(&self, _: &Path) -> bool {
            *self.probed_on.lock().unwrap() = Some(std::thread::current().id());
            self.writable
        }
    }

    fn answer(rx: &Receiver<bool>) -> bool {
        rx.recv_timeout(Duration::from_secs(5)).expect("an answer")
    }

    #[test]
    fn a_network_folder_is_refused_without_probing_it() {
        let p = Probe::new(true, true);
        assert!(!answer(&check_queue_folder(
            PathBuf::from(r"\\server\share"),
            p.clone()
        )));
        assert_eq!(
            *p.probed_on.lock().unwrap(),
            None,
            "no file access on a network path"
        );
    }

    #[test]
    fn the_writability_probe_runs_off_the_calling_thread() {
        let p = Probe::new(false, true);
        assert!(answer(&check_queue_folder(
            PathBuf::from(r"D:\notes"),
            p.clone()
        )));
        let on = p.probed_on.lock().unwrap().expect("probed");
        assert_ne!(
            on,
            std::thread::current().id(),
            "the UI thread never waits on it"
        );
        let unwritable = Probe::new(false, false);
        assert!(!answer(&check_queue_folder(
            PathBuf::from(r"D:\notes"),
            unwritable
        )));
    }

    #[test]
    fn a_damaged_settings_file_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{ not json").unwrap();
        let r = read_settings(&path);
        assert_eq!(r.notice, Some(Notice::SettingsRecovered), "moved aside");
        assert!(!r.trusted, "defaults stand in for it");
        assert_eq!(r.save_refusal, None, "the damaged file is kept as a backup");
        assert_eq!(r.settings, Settings::default());
    }

    #[test]
    fn settings_with_values_not_understood_are_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"autostart":true,"quality":"khz96"}"#).unwrap();
        let r = read_settings(&path);
        assert_eq!(r.notice, Some(Notice::SettingsPartlyRead));
        assert!(!r.trusted, "a default stands in for a value");
        assert_eq!(r.save_refusal, None);
        assert!(r.settings.autostart, "the rest is read");
    }

    #[test]
    fn settings_of_a_newer_version_are_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let newer = scribehook_core::settings::SCHEMA_VERSION + 1;
        std::fs::write(
            &path,
            format!(r#"{{"schema_version":{newer},"autostart":true}}"#),
        )
        .unwrap();
        let r = read_settings(&path);
        assert_eq!(r.notice, Some(Notice::SettingsNewer));
        assert_eq!(r.save_refusal, Some(T::SettingsNewer));
        assert!(r.trusted, "every value was understood");
        assert!(r.settings.autostart);
    }

    #[test]
    fn a_good_or_missing_settings_file_is_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let missing = read_settings(&path);
        assert!(missing.trusted && missing.save_refusal.is_none() && missing.notice.is_none());
        std::fs::write(&path, r#"{"schema_version":1,"autostart":true}"#).unwrap();
        let good = read_settings(&path);
        assert!(good.trusted && good.save_refusal.is_none() && good.notice.is_none());
        assert!(good.settings.autostart);
    }
}
