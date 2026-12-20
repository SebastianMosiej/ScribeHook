//! The Transcription tab (§6.1, §6.6): the ElevenLabs API key, language, model, audio
//! event tags, recording quality and length, and "Test ElevenLabs".

use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use eframe::egui;
use scribehook_core::errors::Stage;
use scribehook_core::secrets::SecretKey;
use scribehook_core::settings::{MainTab, Quality};
use scribehook_core::validate::Problem;

use crate::i18n::{self, Lang, T};
use crate::runtime::control::ControlMsg;
use crate::runtime::test_transcription::{TEST_SECONDS, TestError, TestEvent, TestRequest};
use crate::theme::Theme;
use crate::ui::draft::Draft;
use crate::ui::secret_field::{StoredSecrets, secret_field};
use crate::ui::widgets::{self, SECTION_GAP};

/// The quality choices, in selector order.
const QUALITIES: [Quality; 3] = [Quality::Khz16, Quality::Khz24, Quality::Khz48];
/// The longest recording limit the selector offers, in minutes.
const MAX_RECORDING_LIMIT_MIN: u32 = 240;
/// How often the tab redraws while a test runs (its events come from another thread).
const TEST_REFRESH: Duration = Duration::from_millis(100);

/// Where a test is.
enum TestState {
    /// Waiting for the controller thread's events.
    Running {
        /// Progress and outcome, from the controller thread.
        events: Receiver<TestEvent>,
        /// The recording ended and the upload runs.
        transcribing: bool,
    },
    /// The transcript, or why there is none (already translated).
    Done(Result<String, String>),
}

/// What the tab uses besides its own state.
pub struct TranscriptionView<'a> {
    /// The draft's problems (this tab's are shown above the fields).
    pub problems: &'a [Problem],
    /// To start and cancel the test.
    pub to_control: &'a Sender<ControlMsg>,
    /// UI language.
    pub lang: Lang,
    /// Colors.
    pub theme: &'a Theme,
}

/// The tab's state: the last test.
#[derive(Default)]
pub struct TranscriptionTab {
    /// The last test: running, or its outcome.
    test: Option<TestState>,
}

impl TranscriptionTab {
    /// The last test's transcript, if it gave one.
    pub fn transcript(&self) -> Option<&str> {
        match &self.test {
            Some(TestState::Done(Ok(text))) => Some(text),
            _ => None,
        }
    }

    /// Draws the tab; edits go to `draft`; `stored` says whether the key is saved.
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        draft: &mut Draft,
        stored: &mut StoredSecrets,
        view: TranscriptionView<'_>,
    ) {
        let lang = view.lang;
        self.poll_test(lang);
        widgets::tab_problems(ui, view.problems, MainTab::Transcription, lang, view.theme);
        egui::Grid::new("transcription_fields")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label(i18n::t(lang, T::ApiKeyLabel));
                let has_key = stored.has(&SecretKey::ElevenLabsApiKey);
                secret_field(ui, "api_key", &mut draft.secrets.api_key, has_key, lang);
                ui.end_row();

                let s = &mut draft.settings;
                ui.label(i18n::t(lang, T::TranscriptionLanguage));
                ui.add(
                    egui::TextEdit::singleline(&mut s.transcription_language)
                        .hint_text(i18n::t(lang, T::LanguageAutoHint)),
                );
                ui.end_row();
                ui.label(i18n::t(lang, T::ModelId));
                ui.text_edit_singleline(&mut s.model_id);
                ui.end_row();
                // An empty label cell puts the checkbox under the fields.
                ui.label("");
                ui.checkbox(&mut s.tag_audio_events, i18n::t(lang, T::TagAudioEvents));
                ui.end_row();

                ui.label(i18n::t(lang, T::QualityLabel));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        for q in QUALITIES {
                            ui.radio_value(&mut s.quality, q, i18n::t(lang, quality_label(q)));
                        }
                    });
                    ui.label(
                        egui::RichText::new(i18n::t(lang, quality_hint(s.quality)))
                            .color(view.theme.muted_text),
                    );
                });
                ui.end_row();
                ui.label(i18n::t(lang, T::MaxRecording));
                ui.add(
                    egui::DragValue::new(&mut s.max_recording_min)
                        .range(1..=MAX_RECORDING_LIMIT_MIN)
                        .suffix(format!(" {}", i18n::t(lang, T::Minutes))),
                );
                ui.end_row();
            });
        ui.add_space(SECTION_GAP);
        ui.separator();
        self.draw_test(ui, draft, stored, &view);
    }

    /// "Test ElevenLabs": runs with the saved settings and key, so unsaved edits must be
    /// saved first.
    fn draw_test(
        &mut self,
        ui: &mut egui::Ui,
        draft: &Draft,
        stored: &StoredSecrets,
        view: &TranscriptionView<'_>,
    ) {
        let (lang, theme) = (view.lang, view.theme);
        ui.label(
            egui::RichText::new(i18n::t(lang, T::TestTranscriptionHint)).color(theme.muted_text),
        );
        let dirty = draft.is_dirty();
        let running = matches!(self.test, Some(TestState::Running { .. }));
        ui.horizontal(|ui| {
            let start = egui::Button::new(i18n::t(lang, T::TestTranscription));
            if ui.add_enabled(!dirty && !running, start).clicked() {
                self.test = Some(start_test(draft, stored, view.to_control, lang));
            }
            if running && ui.button(i18n::t(lang, T::Cancel)).clicked() {
                let _ = view.to_control.send(ControlMsg::CancelTest);
            }
            if dirty {
                ui.colored_label(theme.muted_text, i18n::t(lang, T::SaveBeforeTest));
            }
        });
        match &self.test {
            Some(TestState::Running { transcribing, .. }) => {
                ui.ctx().request_repaint_after(TEST_REFRESH);
                ui.horizontal(|ui| {
                    ui.spinner();
                    let step = if *transcribing {
                        T::TestTranscribing
                    } else {
                        T::TestRecording
                    };
                    ui.label(i18n::t(lang, step));
                });
            }
            Some(TestState::Done(Ok(text))) => {
                ui.label(i18n::t(lang, T::TranscriptHeading));
                // Shown, never logged: it is what the user said.
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.add(egui::Label::new(text.as_str()).selectable(true).wrap());
                });
            }
            Some(TestState::Done(Err(why))) => {
                ui.colored_label(theme.error, why);
            }
            None => {}
        }
    }

    /// Takes in the test's progress. A test whose events stop without an outcome (its
    /// thread could not start) counts as failed.
    fn poll_test(&mut self, lang: Lang) {
        let Some(TestState::Running {
            events,
            transcribing,
        }) = &mut self.test
        else {
            return;
        };
        loop {
            match events.try_recv() {
                Ok(TestEvent::Recording) => {}
                Ok(TestEvent::Transcribing) => *transcribing = true,
                Ok(TestEvent::Done(r)) => {
                    let r = r.map_err(|e| i18n::test_error(lang, &e));
                    self.test = Some(TestState::Done(r));
                    return;
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    let e =
                        TestError::Transcription(crate::runtime::no_answer(Stage::Transcription));
                    self.test = Some(TestState::Done(Err(i18n::test_error(lang, &e))));
                    return;
                }
            }
        }
    }
}

/// Starts the test with the saved settings and the stored key on the controller thread.
fn start_test(
    draft: &Draft,
    stored: &StoredSecrets,
    to_control: &Sender<ControlMsg>,
    lang: Lang,
) -> TestState {
    let store = stored.store();
    if crate::app::stored_api_key(&**store).is_none() {
        return TestState::Done(Err(i18n::problem(lang, &Problem::ApiKeyMissing)));
    }
    let saved = draft.base();
    let transcriber = crate::app::transcriber(saved, &**store);
    let (reply, events) = crossbeam_channel::unbounded();
    let request = TestRequest {
        transcriber,
        quality: saved.quality,
        secs: TEST_SECONDS,
        reply,
    };
    // A closed channel means the app is ending; the test then reports no answer.
    let _ = to_control.send(ControlMsg::TestTranscription(request));
    TestState::Running {
        events,
        transcribing: false,
    }
}

/// The selector caption of `q`.
fn quality_label(q: Quality) -> T {
    match q {
        Quality::Khz16 => T::Quality16,
        Quality::Khz24 => T::Quality24,
        Quality::Khz48 => T::Quality48,
    }
}

/// The trade-off of `q` (§6.1).
fn quality_hint(q: Quality) -> T {
    match q {
        Quality::Khz16 => T::QualityHint16,
        Quality::Khz24 => T::QualityHint24,
        Quality::Khz48 => T::QualityHint48,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_whose_events_stop_without_an_outcome_counts_as_failed() {
        let (tx, events) = crossbeam_channel::unbounded();
        tx.send(TestEvent::Transcribing).unwrap();
        drop(tx);
        let mut tab = TranscriptionTab {
            test: Some(TestState::Running {
                events,
                transcribing: false,
            }),
        };
        tab.poll_test(Lang::En);
        assert!(matches!(tab.test, Some(TestState::Done(Err(_)))));
    }

    #[test]
    fn every_quality_has_a_label_and_a_trade_off() {
        for q in QUALITIES {
            for lang in [Lang::En, Lang::Pl] {
                assert!(!i18n::t(lang, quality_label(q)).is_empty());
                assert!(i18n::t(lang, quality_hint(q)).contains("MB/min"));
            }
        }
    }
}
