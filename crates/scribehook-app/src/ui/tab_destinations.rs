//! The Destinations tab (§6.4a, §6.6): the list of webhook destinations, adding one from
//! a preset, its URL and authentication, making it active, deleting it and sending a
//! test message to the saved destination.

use std::collections::BTreeMap;
use std::sync::Arc;

use crossbeam_channel::{Receiver, TryRecvError};
use eframe::egui;
use scribehook_core::destination::{
    AuthMode, Destination, DestinationId, DestinationKind, TIMEOUT_SECS_RANGE,
};
use scribehook_core::errors::{Stage, StageError};
use scribehook_core::secrets::{SecretKey, SecretStore};
use scribehook_core::settings::MainTab;
use scribehook_core::sink::{build_sink, send_test};
use scribehook_core::validate::Problem;

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::destination_list;
use crate::ui::draft::{Draft, SecretField};
use crate::ui::secret_field::{StoredSecrets, secret_field};
use crate::ui::widgets::{self, SECTION_GAP};

/// Name of the thread that sends a test message.
const TEST_THREAD: &str = "destination-test";
/// Header name proposed when switching to token authentication.
const DEFAULT_TOKEN_HEADER: &str = "Authorization";
/// Width of the list column.
const LIST_WIDTH: f32 = 220.0;

/// The authentication modes the selector offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthChoice {
    None,
    Hmac,
    HeaderToken,
}

impl AuthChoice {
    /// Every choice, in selector order.
    const ALL: [AuthChoice; 3] = [AuthChoice::None, AuthChoice::Hmac, AuthChoice::HeaderToken];

    /// The choice that `a` is.
    fn of(a: &AuthMode) -> Self {
        match a {
            AuthMode::None => Self::None,
            AuthMode::Hmac => Self::Hmac,
            AuthMode::HeaderToken { .. } => Self::HeaderToken,
        }
    }

    /// Its caption.
    fn label(self) -> T {
        match self {
            Self::None => T::AuthNone,
            Self::Hmac => T::AuthHmac,
            Self::HeaderToken => T::AuthHeaderToken,
        }
    }
}

/// A test message being sent, or the answer to the last one, for a destination.
enum TestState {
    /// Waiting for the answer on the channel.
    Sending(DestinationId, Receiver<Result<(), StageError>>),
    /// The answer.
    Done(DestinationId, Result<(), StageError>),
}

/// What the tab shows besides its own state.
pub struct DestinationsView<'a> {
    /// The draft's problems (the destination ones concern the active destination).
    pub problems: &'a [Problem],
    /// Queued jobs per destination.
    pub waiting: &'a BTreeMap<DestinationId, usize>,
    /// UI language.
    pub lang: Lang,
    /// Colors.
    pub theme: &'a Theme,
}

/// The tab's state.
pub struct DestinationsTab {
    /// The destination whose details are shown (`None`: the active one).
    selected: Option<DestinationId>,
    /// The kind of the destination "Add" creates.
    new_kind: DestinationKind,
    /// The name of the destination "Add" creates.
    new_name: String,
    /// A deletion waiting for confirmation.
    confirm_delete: Option<DestinationId>,
    /// The last test message.
    test: Option<TestState>,
}

impl Default for DestinationsTab {
    fn default() -> Self {
        Self {
            selected: None,
            new_kind: DestinationKind::Generic,
            new_name: String::new(),
            confirm_delete: None,
            test: None,
        }
    }
}

impl DestinationsTab {
    /// The tab was left (or the window hidden): an open confirmation is dropped.
    pub fn leave(&mut self) {
        self.confirm_delete = None;
    }

    /// Draws the tab; edits go to `draft`; `stored` says which secrets are saved.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        stored: &mut StoredSecrets,
        view: DestinationsView<'_>,
    ) {
        self.poll_test();
        // Shown above everything: one of them may be that no destination is active.
        widgets::tab_problems(
            ui,
            view.problems,
            MainTab::Destinations,
            view.lang,
            view.theme,
        );
        let selected = self
            .selected
            .clone()
            .filter(|id| draft.settings.destinations.iter().any(|d| d.id == *id))
            .unwrap_or_else(|| draft.settings.active_destination.clone());
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(LIST_WIDTH);
                self.draw_list(ui, draft, &selected, stored.store(), view.lang);
            });
            ui.separator();
            ui.vertical(|ui| {
                // Per destination, so field state (focus, cursor) does not carry over.
                ui.push_id(selected.as_str(), |ui| {
                    self.draw_details(ui, draft, &selected, stored, &view);
                });
            });
        });
    }

    /// The destinations and the "Add" row.
    fn draw_list(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        selected: &DestinationId,
        store: &Arc<dyn SecretStore>,
        lang: Lang,
    ) {
        for d in &draft.settings.destinations {
            let name = if d.name.trim().is_empty() {
                i18n::t(lang, T::UnnamedDestination)
            } else {
                &d.name
            };
            let mut text = format!("{name} ({})", i18n::destination_kind(lang, d.kind));
            if d.id == draft.settings.active_destination {
                text = format!("✔ {text} — {}", i18n::t(lang, T::DestActive));
            }
            if ui.selectable_label(d.id == *selected, text).clicked() {
                self.selected = Some(d.id.clone());
                self.confirm_delete = None;
            }
        }
        ui.add_space(SECTION_GAP);
        egui::ComboBox::from_id_salt("new_destination_kind")
            .selected_text(i18n::destination_kind(lang, self.new_kind))
            .show_ui(ui, |ui| {
                for k in DestinationKind::ALL {
                    ui.selectable_value(&mut self.new_kind, k, i18n::destination_kind(lang, k));
                }
            });
        ui.add(
            egui::TextEdit::singleline(&mut self.new_name).hint_text(i18n::t(lang, T::DestNewName)),
        );
        let can_add = !self.new_name.trim().is_empty();
        if ui
            .add_enabled(can_add, egui::Button::new(i18n::t(lang, T::Add)))
            .clicked()
        {
            let id = destination_list::add(draft, self.new_kind, &self.new_name, &**store);
            self.selected = Some(id);
            self.confirm_delete = None;
            self.new_name.clear();
        }
    }

    /// The selected destination's fields and actions.
    fn draw_details(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        id: &DestinationId,
        stored: &mut StoredSecrets,
        view: &DestinationsView<'_>,
    ) {
        let lang = view.lang;
        let active = draft.settings.active_destination == *id;
        let Some(d) = draft.settings.destinations.iter_mut().find(|d| d.id == *id) else {
            return;
        };
        egui::Grid::new("destination_fields")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label(i18n::t(lang, T::DestName));
                ui.text_edit_singleline(&mut d.name);
                ui.end_row();
                ui.label(i18n::t(lang, T::DestKind));
                ui.label(i18n::destination_kind(lang, d.kind));
                ui.end_row();
                ui.label(i18n::t(lang, T::WebhookUrl));
                let has_url = stored.has(&SecretKey::DestinationUrl(id.clone()));
                edit_secret(&mut draft.secrets.urls, id, |f| {
                    secret_field(ui, "url", f, has_url, lang);
                });
                ui.end_row();
                ui.label(i18n::t(lang, T::DestTimeout))
                    .on_hover_text(i18n::t(lang, T::DestTimeoutHint));
                ui.add(
                    egui::DragValue::new(&mut d.timeout_secs)
                        .range(TIMEOUT_SECS_RANGE)
                        .suffix(" s"),
                )
                .on_hover_text(i18n::t(lang, T::DestTimeoutHint));
                ui.end_row();
                // An empty label cell puts the checkbox under the fields.
                ui.label("");
                ui.checkbox(&mut d.follow_redirects, i18n::t(lang, T::FollowRedirects))
                    .on_hover_text(i18n::t(lang, T::FollowRedirectsHint));
                ui.end_row();
                ui.label(i18n::t(lang, T::AuthModeLabel));
                draw_auth_mode(ui, &mut d.auth, lang);
                ui.end_row();
                if let AuthMode::HeaderToken { header } = &mut d.auth {
                    ui.label(i18n::t(lang, T::AuthHeaderName));
                    ui.text_edit_singleline(header);
                    ui.end_row();
                }
                if d.auth != AuthMode::None {
                    let label = if d.auth == AuthMode::Hmac {
                        T::SigningSecret
                    } else {
                        T::AuthToken
                    };
                    ui.label(i18n::t(lang, label));
                    let has = stored.has(&SecretKey::DestinationSecret(id.clone()));
                    edit_secret(&mut draft.secrets.auth, id, |f| {
                        secret_field(ui, "auth", f, has, lang);
                    });
                    ui.end_row();
                }
            });

        ui.add_space(SECTION_GAP);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!active, egui::Button::new(i18n::t(lang, T::SetActive)))
                .clicked()
            {
                draft.settings.active_destination = id.clone();
            }
            if self.confirm_delete.as_ref() == Some(id) {
                let waiting = view.waiting.get(id).copied().unwrap_or(0);
                let question = i18n::confirm_delete_destination(lang, waiting);
                match widgets::confirm_in_place(ui, &question, lang) {
                    Some(true) => {
                        if destination_list::delete(draft, id).is_ok() {
                            self.selected = None;
                        }
                        self.confirm_delete = None;
                    }
                    Some(false) => self.confirm_delete = None,
                    None => {}
                }
                return;
            }
            // Deleting the active destination is refused; the button says why.
            let delete = ui
                .add_enabled(!active, egui::Button::new(i18n::t(lang, T::Delete)))
                .on_disabled_hover_text(i18n::t(lang, T::DeleteActiveRefused));
            if delete.clicked() {
                self.confirm_delete = Some(id.clone());
            }
        });

        ui.add_space(SECTION_GAP);
        self.draw_test(ui, draft, id, stored.store(), view);
    }

    /// The test button and its outcome. Tests the saved destination with the saved
    /// secrets, so any unsaved edit must be saved first.
    fn draw_test(
        &mut self,
        ui: &mut egui::Ui,
        draft: &Draft,
        id: &DestinationId,
        store: &Arc<dyn SecretStore>,
        view: &DestinationsView<'_>,
    ) {
        let (lang, theme) = (view.lang, view.theme);
        let saved = draft.base().destinations.iter().find(|d| d.id == *id);
        let dirty = draft.is_dirty();
        let sending = matches!(self.test, Some(TestState::Sending(..)));
        ui.horizontal(|ui| {
            let ready = saved.is_some() && !dirty && !sending;
            if ui
                .add_enabled(ready, egui::Button::new(i18n::t(lang, T::Test)))
                .clicked()
                && let Some(d) = saved
            {
                let source = draft.base().source.clone();
                self.test = start_test(d.clone(), store.clone(), source, ui.ctx().clone());
            }
            if dirty || saved.is_none() {
                ui.colored_label(theme.muted_text, i18n::t(lang, T::SaveBeforeTest));
            }
            match &self.test {
                Some(TestState::Sending(t, _)) if t == id => {
                    ui.spinner();
                    ui.label(i18n::t(lang, T::TestSending));
                }
                Some(TestState::Done(t, Ok(()))) if t == id => {
                    ui.colored_label(theme.success, i18n::t(lang, T::TestDelivered));
                }
                Some(TestState::Done(t, Err(e))) if t == id => {
                    ui.colored_label(theme.error, i18n::stage_error(lang, e));
                }
                _ => {}
            }
        });
        if let (Some(TestState::Done(t, Err(e))), Some(d)) = (&self.test, saved)
            && t == id
            && let Some(hint) = i18n::delivery_hint(lang, e, d.kind)
        {
            ui.add(egui::Label::new(egui::RichText::new(hint).color(theme.muted_text)).wrap());
        }
    }

    /// Takes in the test's answer when it arrives. A test thread that ended without one
    /// (it panicked) counts as failed, so the button is usable again.
    fn poll_test(&mut self) {
        let Some(TestState::Sending(id, rx)) = &self.test else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(crate::runtime::no_answer(Stage::Delivery)),
        };
        self.test = Some(TestState::Done(id.clone(), result));
    }
}

/// Lets `draw` edit the pending change of `id`'s secret in `edits`. Only real changes
/// are kept, so looking at a destination is not an edit.
fn edit_secret(
    edits: &mut BTreeMap<DestinationId, SecretField>,
    id: &DestinationId,
    draw: impl FnOnce(&mut SecretField),
) {
    let mut field = edits.get(id).cloned().unwrap_or_default();
    draw(&mut field);
    if field == SecretField::Unchanged {
        edits.remove(id);
    } else if edits.get(id) != Some(&field) {
        edits.insert(id.clone(), field);
    }
}

/// The authentication selector. Switching modes resets the header name; the secret
/// stays (it is one stored value whatever the mode uses it for).
fn draw_auth_mode(ui: &mut egui::Ui, auth: &mut AuthMode, lang: Lang) {
    let current = AuthChoice::of(auth);
    egui::ComboBox::from_id_salt("destination_auth")
        .selected_text(i18n::t(lang, current.label()))
        .show_ui(ui, |ui| {
            for choice in AuthChoice::ALL {
                if ui
                    .selectable_label(choice == current, i18n::t(lang, choice.label()))
                    .clicked()
                    && choice != current
                {
                    *auth = match choice {
                        AuthChoice::None => AuthMode::None,
                        AuthChoice::Hmac => AuthMode::Hmac,
                        AuthChoice::HeaderToken => AuthMode::HeaderToken {
                            header: DEFAULT_TOKEN_HEADER.into(),
                        },
                    };
                }
            }
        });
}

/// Sends a test message to `d` on its own thread; the answer comes on the returned
/// state's channel and `ctx` is asked to repaint.
fn start_test(
    d: Destination,
    store: Arc<dyn SecretStore>,
    source: String,
    ctx: egui::Context,
) -> Option<TestState> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let id = d.id.clone();
    let spawned = std::thread::Builder::new()
        .name(TEST_THREAD.into())
        .spawn(move || {
            // The window may be gone by now; then nobody waits for the answer.
            let _ = tx.send(test_destination(&d, &*store, &source));
            ctx.request_repaint();
        });
    match spawned {
        Ok(_) => Some(TestState::Sending(id, rx)),
        Err(e) => {
            tracing::error!(kind = ?e.kind(), "could not start the destination test");
            None
        }
    }
}

/// Delivers the test message to `d` with its stored secrets.
fn test_destination(
    d: &Destination,
    store: &dyn SecretStore,
    source: &str,
) -> Result<(), StageError> {
    let sink = build_sink(crate::app::http(), d, store)?;
    let rt = crate::runtime::test_runtime(Stage::Delivery)?;
    rt.block_on(send_test(
        &*sink,
        source,
        chrono::Local::now().fixed_offset(),
    ))
}

#[cfg(test)]
mod tests {
    use scribehook_core::errors::ErrorClass;
    use scribehook_core::secrets::MemoryStore;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn generic(id: &str) -> Destination {
        Destination::from_preset(
            DestinationId::new(id).unwrap(),
            DestinationKind::Generic,
            id,
        )
    }

    #[test]
    fn test_message_is_delivered_to_the_saved_url() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let server = rt.block_on(MockServer::start());
        rt.block_on(
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(&server),
        );
        let store = MemoryStore::new();
        let d = generic("generic-1");
        store
            .put(&SecretKey::DestinationUrl(d.id.clone()), &server.uri())
            .unwrap();
        assert!(test_destination(&d, &store, "test").is_ok());
        rt.block_on(server.verify());
    }

    #[test]
    fn test_without_a_saved_url_is_a_config_error() {
        let e = test_destination(&generic("generic-2"), &MemoryStore::new(), "test").unwrap_err();
        assert_eq!(e.class, ErrorClass::Config);
    }

    #[test]
    fn a_test_thread_that_ends_without_an_answer_counts_as_failed() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        drop(tx);
        let id = DestinationId::new("generic-1").unwrap();
        let mut tab = DestinationsTab {
            test: Some(TestState::Sending(id, rx)),
            ..Default::default()
        };
        tab.poll_test();
        assert!(matches!(tab.test, Some(TestState::Done(_, Err(_)))));
    }

    #[test]
    fn looking_at_a_secret_is_not_an_edit() {
        let id = DestinationId::new("generic-1").unwrap();
        let mut edits = BTreeMap::new();
        edit_secret(&mut edits, &id, |_| {});
        assert!(edits.is_empty());
        edit_secret(&mut edits, &id, |f| *f = SecretField::Clear);
        assert_eq!(edits.get(&id), Some(&SecretField::Clear));
        edit_secret(&mut edits, &id, |f| *f = SecretField::Unchanged);
        assert!(edits.is_empty(), "back to unchanged drops the entry");
    }
}
