//! The Destinations tab (§6.4a, §6.6): the list of webhook destinations, adding one from
//! a preset, its URL and authentication, making it active, deleting it and sending a
//! test message to the saved destination.

use std::sync::Arc;

use crossbeam_channel::Receiver;
use eframe::egui::{self, RichText};
use scribehook_core::destination::{AuthMode, Destination, DestinationId, DestinationKind};
use scribehook_core::errors::{Stage, StageError};
use scribehook_core::payload::test_payload;
use scribehook_core::secrets::{SecretKey, SecretStore};
use scribehook_core::settings::MainTab;
use scribehook_core::sink::build_sink;
use scribehook_core::validate::{Problem, Severity};

use crate::i18n::{self, Lang, T};
use crate::theme::Theme;
use crate::ui::destination_list::{self, DeleteRefused};
use crate::ui::draft::Draft;
use crate::ui::main_window::problem_tab;
use crate::ui::secret_field::{StoredSecrets, secret_field};

/// Name of the thread that sends a test message.
const TEST_THREAD: &str = "destination-test";
/// Header name proposed when switching to token authentication.
const DEFAULT_TOKEN_HEADER: &str = "Authorization";
/// Width of the list column.
const LIST_WIDTH: f32 = 220.0;
/// Space between sections of the details.
const SECTION_GAP: f32 = 8.0;

/// The authentication modes the selector offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthChoice {
    None,
    Hmac,
    HeaderToken,
}

impl AuthChoice {
    const ALL: [AuthChoice; 3] = [AuthChoice::None, AuthChoice::Hmac, AuthChoice::HeaderToken];

    fn of(a: &AuthMode) -> Self {
        match a {
            AuthMode::None => Self::None,
            AuthMode::Hmac => Self::Hmac,
            AuthMode::HeaderToken { .. } => Self::HeaderToken,
        }
    }

    fn label(self) -> T {
        match self {
            Self::None => T::AuthNone,
            Self::Hmac => T::AuthHmac,
            Self::HeaderToken => T::AuthHeaderToken,
        }
    }
}

/// A test message being sent, or the answer to the last one.
enum TestState {
    Sending(DestinationId, Receiver<Result<(), StageError>>),
    Done(DestinationId, Result<(), StageError>),
}

/// The tab's state.
pub struct DestinationsTab {
    /// The destination whose details are shown (`None`: the active one).
    selected: Option<DestinationId>,
    /// Kind and name for "Add".
    new_kind: DestinationKind,
    new_name: String,
    /// A deletion waiting for confirmation.
    confirm_delete: Option<DestinationId>,
    /// Why the last deletion was refused.
    delete_refused: Option<DeleteRefused>,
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
            delete_refused: None,
            test: None,
        }
    }
}

impl DestinationsTab {
    /// Draws the tab; edits go to `draft`. `problems` are the draft's (the destination
    /// ones concern the active destination); `stored` says which secrets are saved.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        problems: &[Problem],
        stored: &mut StoredSecrets,
        lang: Lang,
        theme: &Theme,
    ) {
        self.poll_test();
        let selected = self
            .selected
            .clone()
            .filter(|id| draft.settings.destinations.iter().any(|d| d.id == *id))
            .unwrap_or_else(|| draft.settings.active_destination.clone());
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(LIST_WIDTH);
                self.draw_list(ui, draft, &selected, stored, lang);
            });
            ui.separator();
            ui.vertical(|ui| {
                self.draw_details(ui, draft, &selected, problems, stored, lang, theme);
            });
        });
    }

    /// The destinations and the "Add" row.
    fn draw_list(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        selected: &DestinationId,
        stored: &StoredSecrets,
        lang: Lang,
    ) {
        for d in &draft.settings.destinations {
            let mut text = format!("{} ({})", d.name, i18n::destination_kind(lang, d.kind));
            if d.id == draft.settings.active_destination {
                text = format!("✔ {text} — {}", i18n::t(lang, T::DestActive));
            }
            if ui.selectable_label(d.id == *selected, text).clicked() {
                self.selected = Some(d.id.clone());
                self.confirm_delete = None;
                self.delete_refused = None;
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
            let id = destination_list::add(draft, self.new_kind, &self.new_name, &**stored.store());
            self.selected = Some(id);
            self.new_name.clear();
        }
    }

    /// The selected destination's fields and actions.
    #[allow(clippy::too_many_arguments)]
    fn draw_details(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        id: &DestinationId,
        problems: &[Problem],
        stored: &mut StoredSecrets,
        lang: Lang,
        theme: &Theme,
    ) {
        let active = draft.settings.active_destination == *id;
        let dirty = draft.is_dirty();
        let saved = draft
            .base()
            .destinations
            .iter()
            .find(|d| d.id == *id)
            .cloned();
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
                let url_key = SecretKey::DestinationUrl(id.clone());
                let has_url = stored.has(&url_key);
                let url = draft.secrets.urls.entry(id.clone()).or_default();
                secret_field(ui, ("url", id.as_str()), url, has_url, lang);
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
                    let key = SecretKey::DestinationSecret(id.clone());
                    let has = stored.has(&key);
                    let field = draft.secrets.auth.entry(id.clone()).or_default();
                    secret_field(ui, ("auth", id.as_str()), field, has, lang);
                    ui.end_row();
                }
            });

        // Validation looks at the active destination only.
        if active {
            for p in problems
                .iter()
                .filter(|p| problem_tab(p) == MainTab::Destinations)
            {
                let color = if p.severity() == Severity::Error {
                    theme.error
                } else {
                    theme.warning
                };
                ui.colored_label(color, i18n::problem(lang, p));
            }
        }

        ui.add_space(SECTION_GAP);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!active, egui::Button::new(i18n::t(lang, T::SetActive)))
                .clicked()
            {
                draft.settings.active_destination = id.clone();
            }
            let delete = ui.add_enabled(!active, egui::Button::new(i18n::t(lang, T::Delete)));
            if delete.clicked() {
                self.confirm_delete = Some(id.clone());
            }
            if active {
                delete.on_disabled_hover_text(i18n::t(lang, T::DeleteActiveRefused));
            }
        });
        if self.confirm_delete.as_ref() == Some(id) {
            ui.horizontal(|ui| {
                ui.label(i18n::t(lang, T::ConfirmDeleteDestination));
                if ui.button(i18n::t(lang, T::Yes)).clicked() {
                    self.delete_refused = destination_list::delete(draft, id).err();
                    self.confirm_delete = None;
                    self.selected = None;
                }
                if ui.button(i18n::t(lang, T::No)).clicked() {
                    self.confirm_delete = None;
                }
            });
        }
        if self.delete_refused == Some(DeleteRefused::Active) {
            ui.colored_label(theme.error, i18n::t(lang, T::DeleteActiveRefused));
        }

        ui.add_space(SECTION_GAP);
        self.draw_test(
            ui,
            id,
            saved,
            dirty,
            stored,
            draft.base().source.clone(),
            lang,
            theme,
        );
    }

    /// The test button and its outcome. Tests the saved destination with the saved
    /// secrets, so unsaved edits must be saved first.
    #[allow(clippy::too_many_arguments)]
    fn draw_test(
        &mut self,
        ui: &mut egui::Ui,
        id: &DestinationId,
        saved: Option<Destination>,
        dirty: bool,
        stored: &StoredSecrets,
        source: String,
        lang: Lang,
        theme: &Theme,
    ) {
        let sending = matches!(self.test, Some(TestState::Sending(..)));
        ui.horizontal(|ui| {
            let ready = saved.is_some() && !dirty && !sending;
            if ui
                .add_enabled(ready, egui::Button::new(i18n::t(lang, T::Test)))
                .clicked()
                && let Some(d) = saved.clone()
            {
                let ctx = ui.ctx().clone();
                self.test = start_test(d, stored.store().clone(), source, ctx);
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
                    ui.colored_label(theme.error, RichText::new(i18n::stage_error(lang, e)));
                }
                _ => {}
            }
        });
    }

    /// Takes in the test's answer when it arrives.
    fn poll_test(&mut self) {
        if let Some(TestState::Sending(id, rx)) = &self.test
            && let Ok(result) = rx.try_recv()
        {
            self.test = Some(TestState::Done(id.clone(), result));
        }
    }
}

/// The authentication selector; switching keeps nothing of the old mode.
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
            let _ = tx.send(send_test(&d, &*store, &source));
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

/// Delivers the test payload to `d` with its stored secrets.
fn send_test(d: &Destination, store: &dyn SecretStore, source: &str) -> Result<(), StageError> {
    let sink = build_sink(d, store)?;
    let payload = test_payload(source, chrono::Local::now().fixed_offset());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| StageError::config(Stage::Delivery, "test runtime unavailable"))?;
    rt.block_on(sink.deliver(&payload))
}

#[cfg(test)]
mod tests {
    use scribehook_core::errors::ErrorClass;
    use scribehook_core::secrets::MemoryStore;
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[test]
    fn test_message_goes_to_the_saved_url_and_reports_a_missing_one() {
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
        let with_url = Destination::from_preset(
            DestinationId::new("generic-1").unwrap(),
            DestinationKind::Generic,
            "Test",
        );
        store
            .put(
                &SecretKey::DestinationUrl(with_url.id.clone()),
                &server.uri(),
            )
            .unwrap();
        assert!(send_test(&with_url, &store, "test").is_ok());

        let without_url = Destination::from_preset(
            DestinationId::new("generic-2").unwrap(),
            DestinationKind::Generic,
            "Test",
        );
        let e = send_test(&without_url, &store, "test").unwrap_err();
        assert_eq!(e.class, ErrorClass::Config);
        rt.block_on(server.verify());
    }
}
