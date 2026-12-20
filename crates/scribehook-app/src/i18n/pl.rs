//! Polish texts (spec §6.8b; wording of the widget and tray from §6.7).

use super::{Catalog, ConfirmAction, Lang, T, format_bytes};
use crate::notify::Notice;
use scribehook_core::audio::AudioError;
use scribehook_core::errors::{ErrorClass, Stage};
use scribehook_core::jobs::{FailureClass, JobState};
use scribehook_core::settings::MicGroup;
use scribehook_core::validate::Problem;

pub(super) struct Pl;

/// Polish plural forms: "1 nagranie", "2 nagrania", "5 nagrań" (12–14 take the third).
enum Plural {
    One,
    Few,
    Many,
}

/// The plural form `n` takes.
fn plural(n: usize) -> Plural {
    if n == 1 {
        Plural::One
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        Plural::Few
    } else {
        Plural::Many
    }
}

impl Catalog for Pl {
    fn text(&self, key: T) -> &'static str {
        match key {
            T::TrayRecord => "Nagrywaj",
            T::TrayStop => "Zatrzymaj i wyślij",
            T::TrayRetryAll => "Ponów wszystkie",
            T::TrayOpenFolder => "Otwórz folder",
            T::TraySettings => "Ustawienia…",
            T::TrayOpenLog => "Otwórz log",
            T::TrayResetWidget => "Przywróć pozycję widżetu",
            T::TrayQuit => "Zakończ",
            T::WidgetStarting => "Uruchamianie…",
            T::WidgetRec => "NAGR",
            T::WidgetSaved => "Zapisano – przetwarzanie",
            T::WidgetStopSend => "Zatrzymaj i wyślij",
            T::WidgetDiscard => "Odrzuć",
            T::TabStatus => "Stan",
            T::TabMicrophones => "Mikrofony",
            T::TabTranscription => "Transkrypcja",
            T::TabDestinations => "Webhooki",
            T::TabStorage => "Pliki",
            T::TabGeneral => "Ogólne",
            T::Save => "Zapisz",
            T::Revert => "Cofnij zmiany",
            T::Close => "Zamknij",
            T::Cancel => "Anuluj",
            T::Delete => "Usuń",
            T::Retry => "Ponów",
            T::RetryAll => "Ponów wszystkie",
            T::Test => "Testuj",
            T::Add => "Dodaj",
            T::Yes => "Tak",
            T::No => "Nie",
            T::DeleteQuestion => "Usunąć?",
            T::OpenFolder => "Otwórz folder",
            T::ProblemsHeading => "Problemy",
            T::NoProblems => "brak",
            T::SeverityError => "Błąd",
            T::SeverityWarning => "Ostrzeżenie",
            T::UnnamedDevice => "Urządzenie bez nazwy",
            T::LanguageSystem => "Systemowy",
            T::LanguageEnglish => "English",
            T::LanguagePolish => "Polski",
            T::HotkeyUnparsable => {
                "Nieprawidłowy skrót (np. Ctrl+Alt+R: Ctrl, Alt lub Win i jeden klawisz)"
            }
            T::HotkeyInUse => "Ten skrót jest już zajęty przez inny program",
            T::HotkeyUnavailable => "Skróty są niedostępne; nagrywaj z menu w zasobniku",
            T::GoTo => "Przejdź do karty",
            T::UnsavedChanges => "Niezapisane zmiany",
            T::SaveFailedSecret => {
                "Nie udało się zapisać sekretu w Menedżerze poświadczeń Windows; ustawienia nie zostały zapisane"
            }
            T::SaveFailedFile => {
                "Nie udało się zapisać pliku ustawień; ustawienia nie zostały zapisane"
            }
            T::AutostartFailed => {
                "Ustawienia zapisano, ale nie udało się zmienić uruchamiania z systemem Windows"
            }
            T::SaveCleanupFailed => {
                "Ustawienia zapisano, ale usunięty sekret nadal jest w Menedżerze poświadczeń Windows"
            }
            T::KindGeneric => "Webhook ogólny",
            T::UnnamedDestination => "Miejsce docelowe bez nazwy",
            T::DestActive => "aktywne",
            T::DestNewName => "Nazwa nowego miejsca docelowego",
            T::DestName => "Nazwa",
            T::DestKind => "Typ",
            T::WebhookUrl => "Adres URL webhooka",
            T::DestTimeout => "Czekaj na odpowiedź",
            T::FollowRedirects => "Podążaj za przekierowaniami",
            T::FollowRedirectsHint => {
                "Dla webhooka, który po przyjęciu notatki odpowiada przekierowaniem, np. aplikacji internetowej Google Apps Script. Sama notatka nigdy nie jest wysyłana ponownie pod inny adres, a nagłówek z tokenem nie opuszcza hosta webhooka."
            }
            T::DestTimeoutHint => {
                "Jak długo wysyłka czeka na odpowiedź webhooka. Przepływ, który odpowiada dopiero po zakończeniu, może potrzebować kilku minut; bez odpowiedzi na czas notatka zostanie wysłana ponownie po 10 minutach."
            }
            T::MayHaveArrived => "brak odpowiedzi na czas; webhook mógł już ją przetworzyć",
            T::AuthModeLabel => "Uwierzytelnianie",
            T::AuthNone => "Brak",
            T::AuthHmac => "Podpis HMAC",
            T::AuthHeaderToken => "Token w nagłówku",
            T::AuthHeaderName => "Nazwa nagłówka",
            T::SigningSecret => "Sekret podpisu",
            T::AuthToken => "Token",
            T::SetActive => "Ustaw jako aktywne",
            T::ConfirmDeleteDestination => "Usunąć to miejsce docelowe?",
            T::DeleteActiveRefused => {
                "Nie można usunąć aktywnego miejsca docelowego; najpierw ustaw jako aktywne inne"
            }
            T::SaveBeforeTest => "Najpierw zapisz zmiany, aby je przetestować",
            T::TestSending => "Wysyłanie…",
            T::TestDelivered => "Dostarczono (HTTP 2xx)",
            T::HintN8nNotFound => {
                "n8n nie ma webhooka dla żądania POST pod tym adresem. W węźle Webhook ustaw HTTP Method na POST. Test URL (…/webhook-test/…) działa tylko, gdy czeka \"Listen for test event\", i tylko dla jednego żądania; Production URL (…/webhook/…) działa tylko, gdy workflow jest aktywny."
            }
            T::HintWebhookNotFound => {
                "Usługa nie zna tego adresu. Sprawdź, czy skopiowano cały URL, czy odbierający workflow lub scenariusz jest włączony i czy przyjmuje żądania POST."
            }
            T::HintWebhookMethod => {
                "Ten adres nie przyjmuje żądań POST. Ustaw odbierający webhook tak, by przyjmował POST."
            }
            T::HintWebhookRefused => {
                "Usługa odrzuciła żądanie. Sprawdź sekret lub token celu tutaj oraz uwierzytelnianie ustawione po stronie odbiorcy."
            }
            T::HintWebhookRedirect => {
                "Adres przekierowuje gdzie indziej. Użyj docelowego URL (często https:// zamiast http:// albo z / na końcu), potem ponów pokazane tu notatki. Podążaj za przekierowaniami pomaga tylko przy webhooku, który odpowiada z innego hosta, np. Google Apps Script."
            }
            T::ApiKeyLabel => "Klucz API ElevenLabs",
            T::TranscriptionLanguage => "Język transkrypcji",
            T::LanguageAutoHint => "Kod języka, np. sv lub ja",
            T::LanguageDetect => "Wykrywaj automatycznie",
            T::OtherChoice => "Inny…",
            T::ModelId => "Model",
            T::AdvancedHeading => "Zaawansowane",
            T::ServiceUrl => "Adres usługi",
            T::ServiceUrlHint => {
                "Puste: https://api.elevenlabs.io. Inny adres (dane w UE, proxy) musi zaczynać się od https://."
            }
            T::TagAudioEvents => "Oznaczaj w tekście dźwięki, np. (śmiech)",
            T::QualityLabel => "Jakość nagrania",
            T::Quality16 => "16 kHz (zalecane)",
            T::Quality24 => "24 kHz",
            T::Quality48 => "48 kHz",
            T::QualityHint16 => {
                "Wszystko, czego potrzebuje rozpoznawanie mowy, i najmniejsze pliki (≈ 1,9 MB/min)."
            }
            T::QualityHint24 => {
                "Lepsza do odsłuchu; transkrypcja nie jest dokładniejsza (≈ 2,9 MB/min)."
            }
            T::QualityHint48 => {
                "Najlepsza do odsłuchu i archiwum; transkrypcja nie jest dokładniejsza (≈ 5,8 MB/min)."
            }
            T::MaxRecording => "Maksymalna długość nagrania",
            T::Minutes => "min",
            T::TestTranscription => "Testuj ElevenLabs",
            T::TestTranscriptionHint => {
                "Nagrywa kilka sekund preferowanym mikrofonem i wysyła nagranie do ElevenLabs w celu transkrypcji; nic nie jest zapisywane."
            }
            T::TestRecording => "Nagrywanie… mów teraz",
            T::TestTranscribing => "Transkrypcja…",
            T::TranscriptHeading => "Transkrypcja:",
            T::TestBusy => "Trwa nagrywanie; spróbuj ponownie, gdy się zakończy",
            T::TestNoMicrophone => "Preferowany mikrofon nie jest podłączony",
            T::TestNoAudio => "Nie nagrano dźwięku",
            T::TestTempFolder => "Nie udało się utworzyć folderu tymczasowego na test",
            T::TestCancelled => "Anulowano",
            T::WorkFolder => "Folder roboczy",
            T::ArchiveFolder => "Folder archiwum",
            T::Change => "Zmień…",
            T::ArchiveEnabled => "Zachowuj dostarczone notatki w archiwum",
            T::ArchiveMaxDays => "Najdłużej przechowuj (dni)",
            T::ArchiveMaxEntries => "Najwięcej notatek",
            T::NoLimitHint => {
                "0 = bez limitu. Notatka znika z archiwum po osiągnięciu któregokolwiek limitu."
            }
            T::DiskWarnBelow => "Ostrzegaj, gdy wolnego miejsca jest mniej niż",
            T::BlockModeLabel => "Blokuj nagrywanie, gdy wolnego miejsca jest mniej niż",
            T::BlockFixed => "Stała wartość",
            T::BlockFromLimit => "Dwukrotność najdłuższego nagrania w tej jakości",
            T::BlockComputed => "Nagrywanie jest blokowane poniżej",
            T::MovingQueue => "Przenoszenie kolejki do nowego folderu…",
            T::MoveAfterRecording => {
                "Kolejka zostanie przeniesiona do nowego folderu po zakończeniu nagrania; wtedy też zostaną zapisane ustawienia."
            }
            T::MoveFailed => {
                "Nie udało się przenieść kolejki; folder roboczy nie został zmieniony."
            }
            T::WorkDirRejected => {
                "Ten folder nie może przechowywać kolejki: nie ma do niego prawa zapisu albo jest na dysku sieciowym."
            }
            T::WorkDirInUse => {
                "Tego folderu używa inny ScribeHook (na innym koncie Windows albo narzędzie deweloperskie); wybierz inny."
            }
            T::NoWorkDir => {
                "ScribeHook nie może się uruchomić: nie można użyć ani wybranego folderu roboczego, ani domyślnego. Może używa go inny ScribeHook (na innym koncie Windows albo narzędzie deweloperskie); szczegóły są w dzienniku."
            }
            T::UiLanguageLabel => "Język",
            T::ThemeLabel => "Motyw",
            T::ThemeFollowSystem => "Zgodnie z Windows",
            T::ThemeFixed => "Zawsze jeden motyw",
            T::ThemeForLight => "W trybie jasnym",
            T::ThemeForDark => "W trybie ciemnym",
            T::HotkeyLabel => "Skrót",
            T::HotkeyPress => "Naciśnij nową kombinację (Esc anuluje).",
            T::HotkeyHint => {
                "Ctrl, Alt lub Win (można dodać Shift) z literą, cyfrą albo F1–F24; F13–F24 także bez modyfikatora. Skróty z Win trzeba wpisać ręcznie."
            }
            T::FailedReminder => "Przypominaj o nagraniach z błędem po (dniach)",
            T::GiveUpAfter => "Przestań ponawiać notatkę po (godzinach)",
            T::SourceLabel => "Źródło",
            T::SourceHint => "Wysyłane z każdą notatką jako \"source\".",
            T::Autostart => "Uruchamiaj z systemem Windows",
            T::StartMinimized => "Uruchamiaj w zasobniku, bez okna",
            T::CloseToTray => "Zamknięcie okna zostawia aplikację w zasobniku",
            T::NotifyOnSuccess => "Powiadamiaj o dostarczeniu notatki",
            T::NotifyOnStart => "Powiadamiaj o uruchomieniu w zasobniku",
            T::AboutHeading => "O programie",
            T::Version => "wersja",
            T::QueueHeading => "Kolejka",
            T::QueueEmpty => "Nic nie czeka na wysłanie.",
            T::ColRecorded => "Nagrano",
            T::ColLength => "Długość",
            T::ColState => "Stan",
            T::ColProblem => "Problem",
            T::ColNextAttempt => "Następna próba",
            T::DeleteAllFailed => "Usuń wszystkie z błędem",
            T::ArchiveHeading => "Archiwum",
            T::ArchiveOff => "Archiwum jest wyłączone.",
            T::ArchiveEmpty => "Archiwum jest puste.",
            T::ArchiveLoading => "Odczytywanie archiwum…",
            T::ArchiveUnreadable => "Nie udało się odczytać archiwum.",
            T::ArchiveDeleteFailed => "Nie udało się usunąć części notatek z archiwum.",
            T::ColDelivered => "Dostarczono",
            T::ClearArchive => "Wyczyść archiwum",
            T::Refresh => "Odśwież",
            T::Newer => "Nowsze",
            T::Older => "Starsze",
            T::OpenLog => "Otwórz log",
            T::OpenWorkFolder => "Otwórz folder roboczy",
            T::Open => "Otwórz",
            T::MissingMicTitle => "Brak preferowanego mikrofonu",
            T::MissingMicBody => {
                "Żaden z preferowanych mikrofonów nie jest podłączony, więc nic nie zostało nagrane. Podłącz jeden z nich albo oznacz podłączony mikrofon jako preferowany."
            }
            T::ConnectedMicrophones => "Podłączone mikrofony",
            T::NoMicrophones => "Żaden mikrofon nie jest podłączony.",
            T::MicrophoneSettings => "Ustawienia mikrofonów",
            T::MakePreferred => "Ustaw jako preferowany",
            T::DiskBlockedTitle => "Za mało wolnego miejsca",
            T::OpenArchive => "Otwórz archiwum",
            T::SecretSaved => "Zapisano; wpisz, aby zastąpić",
            T::SecretNotSet => "Nie ustawiono",
            T::SecretWillBeRemoved => "Zostanie usunięte po zapisaniu",
            T::SecretRemove => "Usuń",
            T::SecretShow => "Pokaż",
            T::ShortDeviceNames => "Pokazuj tylko nazwę urządzenia (część w nawiasie)",
            T::SecretHide => "Ukryj",
            T::SecretKeep => "Cofnij",
            T::MicsHint => {
                "Nagrywanie używa pierwszego podłączonego preferowanego mikrofonu, licząc od góry"
            }
            T::MicPrefer => "Preferuj",
            T::MicMakeNeutral => "Ustaw jako neutralny",
            T::MicBlock => "Zablokuj",
            T::MicUnblock => "Odblokuj",
            T::MoveUp => "W górę",
            T::MoveDown => "W dół",
            T::MicDisconnected => "odłączony",
            T::SettingsUnreadable => {
                "Nie udało się odczytać pliku ustawień, więc nie zostanie nadpisany; napraw lub usuń go i uruchom ponownie"
            }
            T::SettingsNewer => {
                "Ustawienia zapisała nowsza wersja ScribeHook, więc ta ich nie nadpisuje; zmieniaj je w nowszej wersji"
            }
        }
    }

    fn problem(&self, p: &Problem) -> String {
        match p {
            Problem::SecretStoreUnavailable => {
                "Nie można odczytać Menedżera poświadczeń Windows; sekrety są niedostępne.".into()
            }
            Problem::ApiKeyMissing => "Nie ustawiono klucza API ElevenLabs.".into(),
            Problem::TranscriptionLanguageInvalid => "Język transkrypcji musi być 2- lub 3-literowym kodem, np. pl lub en, albo pusty, aby go wykrywać.".into(),
            Problem::TranscriptionUrlInvalid => "Adres usługi transkrypcji musi zaczynać się od https:// albo być pusty (domyślny).".into(),
            Problem::ActiveDestinationMissing => "Nie wybrano aktywnego miejsca docelowego.".into(),
            Problem::DuplicateDestinationId => {
                "Dwa miejsca docelowe mają ten sam identyfikator.".into()
            }
            Problem::WebhookUrlMissing => "Adres URL miejsca docelowego jest pusty.".into(),
            Problem::WebhookUrlInvalid => "Adres URL miejsca docelowego jest nieprawidłowy.".into(),
            Problem::WebhookUrlInsecureHttp => {
                "Adres URL używa http: transkrypcje są wysyłane bez szyfrowania.".into()
            }
            Problem::DestinationUrlUnexpectedHost => {
                "Host adresu URL nie pasuje do typu miejsca docelowego.".into()
            }
            Problem::DestinationSecretMissing => {
                "Miejsce docelowe używa tokenu w nagłówku, ale token nie jest ustawiony.".into()
            }
            Problem::NoPreferredMicrophone => "Nie ustawiono preferowanego mikrofonu.".into(),
            Problem::MaxRecordingOutOfRange => {
                let r = scribehook_core::limits::RECORDING_MINUTES;
                format!("Maksymalna długość nagrania musi mieścić się w zakresie od {} do {} minut.", r.start(), r.end())
            }
            Problem::WorkDirNotWritable => "Brak prawa zapisu do folderu roboczego.".into(),
            Problem::WorkDirNetwork => "Folder roboczy jest na dysku sieciowym.".into(),
            Problem::WorkDirCloudSynced => "Folder roboczy jest synchronizowany z chmurą.".into(),
            Problem::ArchiveDirNotWritable => "Brak prawa zapisu do folderu archiwum.".into(),
            Problem::ArchiveDirNetwork => "Folder archiwum jest na dysku sieciowym.".into(),
            Problem::ArchiveDirCloudSynced => {
                "Folder archiwum jest synchronizowany z chmurą.".into()
            }
            Problem::ArchiveUnbounded => {
                "Archiwum nie ma limitu wieku ani liczby wpisów i będzie rosło.".into()
            }
            Problem::WarnNotAboveBlock { warn, block } => format!(
                "Próg ostrzeżenia o miejscu ({}) musi być wyższy niż próg blokady nagrywania ({}).",
                format_bytes(Lang::Pl, *warn),
                format_bytes(Lang::Pl, *block)
            ),
        }
    }

    fn stage(&self, s: Stage) -> &'static str {
        match s {
            Stage::Transcription => "Transkrypcja",
            Stage::Delivery => "Wysyłanie",
        }
    }

    fn error_class(&self, c: ErrorClass) -> &'static str {
        match c {
            ErrorClass::Retryable => "błąd przejściowy, nastąpi ponowienie",
            ErrorClass::Config => "sprawdź ustawienia",
            ErrorClass::Content => "odrzucono",
        }
    }

    fn failure(&self, f: FailureClass) -> &'static str {
        match f {
            FailureClass::Config => "Problem z ustawieniami",
            FailureClass::Content => "Odrzucone przez usługę",
            FailureClass::Exhausted => "Wyczerpano ponowienia",
        }
    }

    fn audio_error(&self, e: &AudioError) -> String {
        match e {
            AudioError::DeviceNotFound => "Mikrofon nie jest podłączony.".into(),
            AudioError::Backend { op, code } => {
                format!("Błąd dźwięku Windows ({op}, {code:#010x}).")
            }
            AudioError::MicNotResponding => "Mikrofon nie przesyła dźwięku.".into(),
            AudioError::NotPrepared => "Mikrofon nie był gotowy.".into(),
            AudioError::Io {
                kind: std::io::ErrorKind::StorageFull,
                ..
            } => "Dysk jest pełny.".into(),
            AudioError::Io { op, kind } => format!("Błąd pliku ({op}, {kind:?})."),
            AudioError::RecorderGone => {
                "Nagrywanie przestało działać; uruchom ScribeHook ponownie, aby nagrywać.".into()
            }
            // `AudioError` is non-exhaustive; a new variant shows its short code.
            other => format!("Błąd dźwięku ({other})."),
        }
    }

    fn mic_group(&self, g: MicGroup) -> &'static str {
        match g {
            MicGroup::Preferred => "Preferowane",
            MicGroup::Neutral => "Neutralne",
            MicGroup::Blocked => "Zablokowane",
        }
    }

    fn job_state(&self, s: JobState) -> &'static str {
        match s {
            JobState::Recording => "Nagrywanie",
            JobState::Recorded => "Czeka na transkrypcję",
            JobState::Transcribed => "Czeka na wysłanie",
            JobState::Delivered => "Wysłano",
            JobState::Failed => "Błąd",
            JobState::Discarded => "Odrzucono",
        }
    }

    fn queue_summary(&self, pending: usize, failed: usize) -> String {
        format!("Kolejka (oczekujące: {pending}, błędy: {failed})")
    }

    fn hotkey_types(&self, c: char) -> String {
        format!(
            "Na Twojej klawiaturze ten skrót wpisuje „{c}”: gdy ScribeHook działa, żaden program nie dostanie tego znaku. Wybierz inny klawisz albo dodaj Win."
        )
    }

    fn same_name_offer(&self, name: &str) -> String {
        format!(
            "„{name}” ma nazwę Twojego preferowanego mikrofonu. Jeśli to ten sam mikrofon, ustaw go jako preferowany; tę nazwę często mają też inne urządzenia."
        )
    }

    fn unreadable_jobs(&self, n: usize) -> String {
        if n == 1 {
            "Nie udało się odczytać 1 nagrania z folderu roboczego; mogła je zapisać nowsza wersja. Zostaje tam; nic nie zostało usunięte.".into()
        } else {
            format!(
                "Nie udało się odczytać nagrań z folderu roboczego: {n}. Mogła je zapisać nowsza wersja. Zostają tam; nic nie zostało usunięte."
            )
        }
    }

    fn jobs_of_deleted_destination(&self, n: usize) -> String {
        match plural(n) {
            Plural::One => "1 nagranie w kolejce jest kierowane do niego i zakończy się błędem; usuń je na karcie Stan."
                .into(),
            Plural::Few => format!(
                "{n} nagrania w kolejce są kierowane do niego i zakończą się błędem; usuń je na karcie Stan."
            ),
            Plural::Many => format!(
                "{n} nagrań w kolejce jest kierowanych do niego i zakończy się błędem; usuń je na karcie Stan."
            ),
        }
    }

    fn confirm(&self, action: ConfirmAction) -> String {
        match action {
            ConfirmAction::DeleteOne => {
                "Usunąć to nagranie z błędem? Nie zostało dostarczone i nie da się go odzyskać."
                    .into()
            }
            ConfirmAction::DeleteFailed { n } => match plural(n) {
                Plural::One => {
                    "Usunąć 1 nagranie z błędem? Nie zostało dostarczone i nie da się go odzyskać."
                        .into()
                }
                Plural::Few => format!(
                    "Usunąć {n} nagrania z błędem? Nie zostały dostarczone i nie da się ich odzyskać."
                ),
                Plural::Many => format!(
                    "Usunąć {n} nagrań z błędem? Nie zostały dostarczone i nie da się ich odzyskać."
                ),
            },
            ConfirmAction::DeleteArchived => {
                "Usunąć tę notatkę z archiwum (nagranie i transkrypcję)?".into()
            }
            ConfirmAction::ClearArchive { n } => match plural(n) {
                Plural::One => "Usunąć 1 notatkę z archiwum (nagranie i transkrypcję)?".into(),
                Plural::Few => format!("Usunąć {n} notatki z archiwum (nagrania i transkrypcje)?"),
                Plural::Many => format!("Usunąć {n} notatek z archiwum (nagrania i transkrypcje)?"),
            },
            ConfirmAction::QuitWithWork {
                pending,
                recording,
                unsaved,
            } => {
                let mut text = String::new();
                if recording {
                    text.push_str(
                        "Trwa nagrywanie; zostanie zachowane i wysłane po następnym uruchomieniu. ",
                    );
                }
                if pending > 0 {
                    text.push_str(&match plural(pending) {
                        Plural::One => "1 nagranie czeka na wysłanie; wysyłanie wznowi się po następnym uruchomieniu. ".to_string(),
                        Plural::Few => format!("{pending} nagrania czekają na wysłanie; wysyłanie wznowi się po następnym uruchomieniu. "),
                        Plural::Many => format!("{pending} nagrań czeka na wysłanie; wysyłanie wznowi się po następnym uruchomieniu. "),
                    });
                }
                if unsaved {
                    text.push_str("Niezapisane zmiany ustawień zostaną utracone. ");
                }
                text.push_str("Zakończyć mimo to?");
                text
            }
        }
    }

    fn archive_summary(&self, n: usize, size: &str) -> String {
        let noun = match plural(n) {
            Plural::One => "notatka",
            Plural::Few => "notatki",
            Plural::Many => "notatek",
        };
        format!("{n} {noun}, {size}")
    }

    fn notice(&self, n: &Notice) -> (String, String) {
        let (title, body): (&str, String) = match n {
            Notice::Delivered => ("Notatka dostarczona", "Notatka dotarła do celu.".into()),
            Notice::Failed { class, n: 1 } => (
                "Notatka nie została dostarczona",
                format!(
                    "{}. Nagranie zostaje zachowane; szczegóły w zakładce Stan.",
                    self.failure(*class)
                ),
            ),
            Notice::Failed { class, n: count } => {
                // Two or more: one note is the arm above.
                let notes = match plural(*count) {
                    Plural::Many => "notatek",
                    _ => "notatki",
                };
                (
                    "Notatki nie zostały dostarczone",
                    format!(
                        "{count} {notes}: {}. Nagrania zostają zachowane; szczegóły w zakładce Stan.",
                        self.failure(*class)
                    ),
                )
            }
            Notice::ArchiveFailed { n: 1 } => (
                "Notatka nie trafiła do archiwum",
                "Notatka została dostarczona, ale nie trafiła do archiwum. Zostaje w folderze roboczym; kolejna próba nastąpi później.".into(),
            ),
            Notice::ArchiveFailed { n: count } => {
                let notes = match plural(*count) {
                    Plural::Many => "notatek zostało dostarczonych, ale nie trafiło",
                    _ => "notatki zostały dostarczone, ale nie trafiły",
                };
                (
                    "Notatki nie trafiły do archiwum",
                    format!("{count} {notes} do archiwum. Zostają w folderze roboczym; kolejna próba nastąpi później."),
                )
            }
            Notice::DeviceLost => (
                "Odłączono mikrofon",
                "Nagrywanie zostało zatrzymane. Nagrany fragment zostaje zachowany i zostanie wysłany.".into(),
            ),
            Notice::LimitReached => (
                "Osiągnięto limit nagrania",
                "Nagrywanie zostało zatrzymane. Notatka zostanie wysłana.".into(),
            ),
            Notice::DiskBlockedStopped => (
                "Za mało wolnego miejsca",
                "Nagrywanie zostało zatrzymane, aby dysk się nie zapełnił. Nagrany fragment zostaje zachowany i zostanie wysłany.".into(),
            ),
            Notice::DiskLow { archive_bytes: 0 } => (
                "Mało miejsca na dysku",
                "Na dysku folderu roboczego kończy się wolne miejsce. Nagrywanie nadal działa.".into(),
            ),
            Notice::DiskLow { archive_bytes } => (
                "Mało miejsca na dysku",
                format!(
                    "Na dysku folderu roboczego kończy się wolne miejsce. Nagrywanie nadal działa. Archiwum: {}.",
                    format_bytes(Lang::Pl, *archive_bytes)
                ),
            ),
            Notice::FailedOverdue { n } => {
                let (title, body) = match plural(*n) {
                    Plural::One => ("Nagranie czeka", "nagranie nie zostało dostarczone i nadal czeka"),
                    Plural::Few => ("Nagrania czekają", "nagrania nie zostały dostarczone i nadal czekają"),
                    Plural::Many => ("Nagrania czekają", "nagrań nie zostało dostarczonych i nadal czeka"),
                };
                (title, format!("{n} {body}. Szczegóły w zakładce Stan."))
            }
            Notice::RecordingInterrupted(e) => (
                "Nagrywanie przerwane",
                format!(
                    "{} Nagrany fragment zostaje zachowany i zostanie wysłany.",
                    self.audio_error(e)
                ),
            ),
            Notice::RecordingFailed(e) => (
                "Nagrywanie nie rozpoczęło się",
                format!("{} Nic nie zostało nagrane.", self.audio_error(e)),
            ),
            Notice::ConfigIncomplete => (
                "Ustawienia wymagają uwagi",
                "Nic nie zostało nagrane. Zakładka Stan pokazuje, co poprawić.".into(),
            ),
            Notice::QueueMoving => (
                "Nagrywanie niedostępne",
                "Kolejka przenosi się do nowego folderu roboczego. Nagrywanie będzie możliwe za chwilę.".into(),
            ),
            Notice::RecordingNotQueued => (
                "Nagranie jeszcze nie w kolejce",
                "Nagranie jest zapisane na dysku, ale nie udało się dodać go do kolejki. Trafi do niej najpóźniej przy następnym uruchomieniu.".into(),
            ),
            Notice::SettingsRecovered => (
                "Przywrócono ustawienia",
                "Plik ustawień był uszkodzony; użyto ostatniej kopii zapasowej. Sprawdź ustawienia.".into(),
            ),
            Notice::SettingsPartlyRead { copied: true } => (
                "Nie rozpoznano części ustawień",
                "Używane są dla nich wartości domyślne, a obok pliku ustawień zachowano jego kopię. Sprawdź ustawienia.".into(),
            ),
            Notice::SettingsPartlyRead { copied: false } => (
                "Nie rozpoznano części ustawień",
                "Używane są dla nich wartości domyślne. Nie udało się zachować kopii pliku ustawień, więc zapisanie ustawień je usunie. Sprawdź ustawienia.".into(),
            ),
            Notice::SettingsNewer => (
                "Ustawienia z nowszej wersji",
                "ScribeHook używa tego, co z nich rozumie, i nie zmienia pliku. Ustawienia zmieniaj w nowszej wersji.".into(),
            ),
            Notice::WorkDirFallback => (
                "Folder roboczy niedostępny",
                "Wybranego folderu roboczego nie można użyć, więc na razie używany jest domyślny. Szczegóły w zakładce Pliki.".into(),
            ),
            Notice::WorkDirInUse => (
                "Folder roboczy w użyciu",
                "Wybranego folderu roboczego używa inny ScribeHook (na innym koncie Windows albo narzędzie deweloperskie), więc na razie używany jest domyślny. Nic nie zostało przeniesione.".into(),
            ),
            Notice::Started { hotkey } => (
                "ScribeHook działa",
                format!("Naciśnij {hotkey}, aby nagrać notatkę. ScribeHook czeka w zasobniku."),
            ),
            Notice::Panic => (
                "Błąd ScribeHook",
                "Błąd wewnętrzny zapisano w logu. Nagrania są bezpieczne; jeśli ScribeHook przestanie działać, uruchom go ponownie.".into(),
            ),
        };
        (title.into(), body)
    }

    fn disk_blocked(&self, free: &str, block: &str) -> String {
        format!(
            "Na dysku folderu roboczego zostało tylko {free} wolnego miejsca; nagrywanie wymaga co najmniej {block}. Nic nie zostało nagrane i nic nie jest usuwane, aby zrobić miejsce: zwolnij miejsce albo wybierz inny folder roboczy."
        )
    }

    fn low_space(&self, free: &str, limit: &str, blocked: bool) -> String {
        if blocked {
            format!(
                "Za mało miejsca na dysku, by nagrywać: wolne {free}, nagrywanie jest blokowane poniżej {limit}."
            )
        } else {
            format!("Mało miejsca na dysku: wolne {free}, ostrzeżenie zaczyna się poniżej {limit}.")
        }
    }

    fn decimal_separator(&self) -> char {
        ','
    }
}
