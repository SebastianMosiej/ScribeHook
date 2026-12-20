use scribehook_app::controller::{
    Controller, Effect, Input, Notice, RecPhase, SAVED_SHOWN, TestRefusal,
};
use scribehook_core::audio::recorder::{RecorderCommand, RecorderEvent};
use scribehook_core::audio::{AudioError, DeviceInfo};
use scribehook_core::settings::{BlockMode, MainTab, MicEntry, MicGroup, Settings};
use scribehook_core::validate::Problem;
use std::time::{Duration, Instant};

const PLENTY: u64 = 100_000_000_000;

fn mic() -> DeviceInfo {
    DeviceInfo {
        id: "mic-1".into(),
        name: "USB Mic".into(),
    }
}

fn other() -> DeviceInfo {
    DeviceInfo {
        id: "mic-2".into(),
        name: "Webcam".into(),
    }
}

fn settings() -> Settings {
    let mut s = Settings {
        microphones: vec![MicEntry {
            id: "mic-1".into(),
            last_name: "USB Mic".into(),
            group: MicGroup::Preferred,
        }],
        ..Settings::default()
    };
    s.disk.warn_bytes = 2_000_000_000;
    s.disk.block = BlockMode::Fixed { bytes: 500_000_000 };
    s
}

fn ctl() -> Controller {
    Controller::new(settings(), Vec::new())
}

fn prepare(id: &str) -> Effect {
    Effect::Recorder(RecorderCommand::Prepare {
        device_id: id.into(),
    })
}

fn create() -> Effect {
    Effect::CreateJob {
        device_name: "USB Mic".into(),
    }
}

fn prepared() -> Input {
    Input::Recorder(RecorderEvent::Prepared {
        device_name: "USB Mic".into(),
    })
}

fn live() -> Input {
    Input::Recorder(RecorderEvent::Live {
        device_name: "USB Mic".into(),
    })
}

/// Hotkey → disk check → device list, as the runtime answers them.
fn start_flow(c: &mut Controller, t: Instant) -> Vec<Effect> {
    let mut all = c.handle(t, Input::Hotkey);
    all.extend(c.handle(t, Input::FreeBytes(PLENTY)));
    all.extend(c.handle(t, Input::DevicesListed(vec![mic()])));
    all
}

/// A fresh controller that is recording (`Live`).
fn live_ctl(t: Instant) -> Controller {
    let mut c = ctl();
    start_flow(&mut c, t);
    c.handle(t, prepared());
    c.handle(t, live());
    assert!(matches!(c.phase(), RecPhase::Live { .. }));
    c
}

fn count(effects: &[Effect], f: impl Fn(&Effect) -> bool) -> usize {
    effects.iter().filter(|e| f(e)).count()
}

#[test]
fn hotkey_idle_with_preferred_mic_starts_recording() {
    let t = Instant::now();
    let mut c = ctl();
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
    assert_eq!(
        c.handle(t, Input::FreeBytes(PLENTY)),
        vec![Effect::ListDevices]
    );
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![other(), mic()])),
        vec![Effect::ShowWidget, prepare("mic-1")]
    );
    assert!(matches!(c.phase(), RecPhase::Preparing { .. }));
    assert_eq!(c.handle(t, prepared()), vec![create()]);
    assert_eq!(
        c.phase(),
        &RecPhase::Starting {
            stop_requested: false
        }
    );
    assert_eq!(c.handle(t, live()), vec![Effect::RepaintWidget]);
    assert_eq!(
        c.phase(),
        &RecPhase::Live {
            since: t,
            device_name: "USB Mic".into()
        }
    );
}

#[test]
fn second_recording_reuses_the_prepared_device() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    c.handle(t, Input::Hotkey);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Stopped { duration_ms: 900 }),
    );
    // Hotkey right away, while "Saved" is still shown: no new Prepare, no second ShowWidget.
    assert_eq!(
        c.handle(t, Input::Hotkey),
        vec![Effect::CheckFreeSpace, Effect::RepaintWidget]
    );
    c.handle(t, Input::FreeBytes(PLENTY));
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![create()]
    );
}

#[test]
fn hotkey_live_stops() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    assert_eq!(
        c.handle(t, Input::Hotkey),
        vec![
            Effect::Recorder(RecorderCommand::Stop),
            Effect::RepaintWidget
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Finishing);
    let ev = RecorderEvent::Stopped { duration_ms: 1200 };
    assert_eq!(
        c.handle(t, Input::Recorder(ev.clone())),
        vec![Effect::CompleteJob(ev), Effect::RepaintWidget]
    );
    assert!(matches!(c.phase(), RecPhase::Saved { .. }));
}

#[test]
fn widget_stop_acts_like_the_hotkey_while_recording_only() {
    let t = Instant::now();
    let mut c = ctl();
    assert!(c.handle(t, Input::WidgetStop).is_empty(), "idle: nothing");
    let mut c = live_ctl(t);
    assert_eq!(
        c.handle(t, Input::WidgetStop),
        vec![
            Effect::Recorder(RecorderCommand::Stop),
            Effect::RepaintWidget
        ]
    );
}

#[test]
fn double_hotkey_during_start_creates_one_job() {
    let t = Instant::now();
    let mut c = ctl();
    let mut all = c.handle(t, Input::Hotkey);
    all.extend(c.handle(t, Input::Hotkey)); // during the disk check
    all.extend(c.handle(t, Input::FreeBytes(PLENTY)));
    all.extend(c.handle(t, Input::DevicesListed(vec![mic()])));
    all.extend(c.handle(t, Input::Hotkey)); // while preparing
    all.extend(c.handle(t, prepared()));
    all.extend(c.handle(t, Input::Hotkey)); // while starting
    assert_eq!(count(&all, |e| *e == Effect::CheckFreeSpace), 1);
    assert_eq!(count(&all, |e| matches!(e, Effect::CreateJob { .. })), 1);
    assert_eq!(
        c.phase(),
        &RecPhase::Starting {
            stop_requested: true
        }
    );
    // The first packet arrives: the recording stops at once and keeps that audio.
    assert_eq!(
        c.handle(t, live()),
        vec![
            Effect::Recorder(RecorderCommand::Stop),
            Effect::RepaintWidget
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Finishing);
}

#[test]
fn discard_removes_job_and_enqueues_nothing() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    assert_eq!(
        c.handle(t, Input::WidgetDiscard),
        vec![
            Effect::Recorder(RecorderCommand::Discard),
            Effect::RemoveJob,
            Effect::HideWidget
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
    // Discard emits no event; a late tick changes nothing.
    assert!(c.handle(t + Duration::from_secs(5), Input::Tick).is_empty());
}

#[test]
fn discard_while_preparing_has_no_job_to_remove() {
    let t = Instant::now();
    let mut c = ctl();
    start_flow(&mut c, t);
    assert_eq!(c.handle(t, Input::WidgetDiscard), vec![Effect::HideWidget]);
    assert_eq!(c.phase(), &RecPhase::Idle);
    // The Prepare still completes; the next recording uses it.
    assert!(c.handle(t, prepared()).is_empty());
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![Effect::ShowWidget, create()]
    );
}

#[test]
fn no_preferred_shows_missing_mic_and_second_hotkey_focuses_it() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![other()])),
        vec![Effect::ShowMissingMic {
            connected: vec![(other(), MicGroup::Neutral)],
            same_name: None,
        }]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::FocusMissingMic]);
    assert!(c.handle(t, Input::MissingMicClosed).is_empty());
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn missing_mic_dialog_closes_when_a_preferred_mic_appears() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    c.handle(t, Input::DevicesListed(vec![other()]));
    // The user marks a microphone as preferred and saves; the devices are listed again.
    c.handle(t, Input::SettingsApplied(Box::new(settings()), Vec::new()));
    let effects = c.handle(t, Input::DevicesListed(vec![mic(), other()]));
    assert!(effects.contains(&Effect::CloseMissingMic), "{effects:?}");
    // The hotkey records again instead of focusing a window that is gone.
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn disk_block_refuses_and_warn_records_with_notice() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::Hotkey);
    assert_eq!(
        c.handle(t, Input::FreeBytes(100_000_000)),
        vec![Effect::ShowDiskBlocked {
            free: 100_000_000,
            block: 500_000_000
        }]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
    c.handle(t, Input::Hotkey);
    assert_eq!(
        c.handle(t, Input::FreeBytes(1_000_000_000)),
        vec![Effect::Notify(Notice::DiskLow), Effect::ListDevices]
    );
    assert!(matches!(
        c.handle(t, Input::DevicesListed(vec![mic()]))[..],
        [Effect::ShowWidget, _]
    ));
}

#[test]
fn revalidated_problems_gate_the_hotkey() {
    let t = Instant::now();
    let mut c = Controller::new(settings(), Vec::new());
    assert!(
        c.handle(t, Input::Revalidated(vec![Problem::ApiKeyMissing]))
            .is_empty()
    );
    assert_eq!(
        c.handle(t, Input::Hotkey),
        vec![
            Effect::OpenSettings {
                tab: MainTab::Status
            },
            Effect::Notify(Notice::ConfigIncomplete)
        ]
    );
    c.handle(t, Input::Revalidated(Vec::new()));
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn config_errors_open_settings_instead_of_recording() {
    let t = Instant::now();
    let mut c = Controller::new(settings(), vec![Problem::ApiKeyMissing]);
    assert_eq!(
        c.handle(t, Input::Hotkey),
        vec![
            Effect::OpenSettings {
                tab: MainTab::Status
            },
            Effect::Notify(Notice::ConfigIncomplete)
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
    // Warnings alone do not block.
    let mut c = Controller::new(settings(), vec![Problem::ArchiveUnbounded]);
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn settings_applied_updates_problems_and_relists() {
    let t = Instant::now();
    let mut c = Controller::new(settings(), vec![Problem::ApiKeyMissing]);
    assert_eq!(
        c.handle(t, Input::SettingsApplied(Box::new(settings()), Vec::new())),
        vec![Effect::ListDevices]
    );
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn device_lost_keeps_audio_and_notifies() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    let ev = RecorderEvent::DeviceLost { duration_ms: 500 };
    assert_eq!(
        c.handle(t, Input::Recorder(ev.clone())),
        vec![
            Effect::CompleteJob(ev),
            Effect::Notify(Notice::MicLost),
            Effect::RepaintWidget
        ]
    );
    assert!(matches!(c.phase(), RecPhase::Saved { .. }));
}

#[test]
fn other_endings_notify() {
    let t = Instant::now();
    let err = AudioError::Io {
        op: "wav_write",
        kind: std::io::ErrorKind::StorageFull,
    };
    for (ev, notice) in [
        (
            RecorderEvent::LimitReached { duration_ms: 9 },
            Notice::LimitReached,
        ),
        (
            RecorderEvent::DiskBlocked { duration_ms: 9 },
            Notice::DiskFull,
        ),
        (
            RecorderEvent::Interrupted {
                duration_ms: 9,
                error: err.clone(),
            },
            Notice::RecordingInterrupted(err.clone()),
        ),
    ] {
        let mut c = live_ctl(t);
        let out = c.handle(t, Input::Recorder(ev.clone()));
        assert_eq!(
            out,
            vec![
                Effect::CompleteJob(ev),
                Effect::Notify(notice),
                Effect::RepaintWidget
            ]
        );
    }
}

#[test]
fn error_event_removes_job() {
    let t = Instant::now();
    let mut c = ctl();
    start_flow(&mut c, t);
    c.handle(t, prepared());
    let e = AudioError::MicNotResponding;
    assert_eq!(
        c.handle(t, Input::Recorder(RecorderEvent::Error(e.clone()))),
        vec![
            Effect::RemoveJob,
            Effect::Notify(Notice::RecordingFailed(e)),
            Effect::HideWidget
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
}

#[test]
fn prepare_error_notifies_without_a_job() {
    let t = Instant::now();
    let mut c = ctl();
    start_flow(&mut c, t);
    let e = AudioError::DeviceNotFound;
    assert_eq!(
        c.handle(t, Input::Recorder(RecorderEvent::Error(e.clone()))),
        vec![
            Effect::Notify(Notice::RecordingFailed(e)),
            Effect::HideWidget
        ]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
}

#[test]
fn saved_hides_after_saved_shown() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    c.handle(t, Input::Hotkey);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Stopped { duration_ms: 900 }),
    );
    assert!(
        c.handle(t + SAVED_SHOWN - Duration::from_millis(1), Input::Tick)
            .is_empty()
    );
    assert_eq!(
        c.handle(t + SAVED_SHOWN, Input::Tick),
        vec![Effect::HideWidget]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
}

#[test]
fn quit_while_live_stops_and_keeps_audio() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    assert_eq!(
        c.handle(t, Input::Quit),
        vec![
            Effect::Recorder(RecorderCommand::Stop),
            Effect::RepaintWidget
        ]
    );
    let ev = RecorderEvent::Stopped { duration_ms: 700 };
    assert_eq!(
        c.handle(t, Input::Recorder(ev.clone())),
        vec![Effect::CompleteJob(ev), Effect::Exit]
    );
}

#[test]
fn quit_when_idle_exits_at_once() {
    let mut c = ctl();
    assert_eq!(c.handle(Instant::now(), Input::Quit), vec![Effect::Exit]);
}

#[test]
fn quit_guard_exits_after_timeout() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    c.handle(t, Input::Quit);
    assert!(
        c.handle(t + Duration::from_millis(4900), Input::Tick)
            .is_empty()
    );
    assert_eq!(
        c.handle(t + Duration::from_secs(5), Input::Tick),
        vec![Effect::Exit]
    );
    assert!(
        c.handle(t + Duration::from_secs(6), Input::Tick).is_empty(),
        "exits once"
    );
}

#[test]
fn device_change_while_idle_reprepares() {
    let t = Instant::now();
    let mut c = ctl();
    assert_eq!(c.handle(t, Input::DeviceChanged), vec![Effect::ListDevices]);
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![prepare("mic-1")]
    );
    assert!(c.handle(t, prepared()).is_empty());
    assert_eq!(c.phase(), &RecPhase::Idle);
    // The same list again: already prepared, nothing to do.
    assert!(c.handle(t, Input::DevicesListed(vec![mic()])).is_empty());
    // Recording now skips the Prepare.
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![Effect::ShowWidget, create()]
    );
}

#[test]
fn device_change_while_recording_waits_for_the_end() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    assert!(c.handle(t, Input::DeviceChanged).is_empty());
    c.handle(t, Input::Hotkey);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Stopped { duration_ms: 900 }),
    );
    assert_eq!(
        c.handle(t + Duration::from_secs(2), Input::Tick),
        vec![Effect::HideWidget, Effect::ListDevices]
    );
}

#[test]
fn settings_saved_while_recording_reprepare_at_the_end() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    // A new preferred microphone saved mid-recording must not be forgotten.
    assert!(
        c.handle(t, Input::SettingsApplied(Box::new(settings()), Vec::new()))
            .is_empty()
    );
    c.handle(t, Input::Hotkey);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Stopped { duration_ms: 900 }),
    );
    assert_eq!(
        c.handle(t + Duration::from_secs(2), Input::Tick),
        vec![Effect::HideWidget, Effect::ListDevices]
    );
}

#[test]
fn reprepare_after_device_lost() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::DeviceLost { duration_ms: 500 }),
    );
    c.handle(t + Duration::from_secs(2), Input::Tick);
    let out = start_flow(&mut c, t + Duration::from_secs(3));
    assert!(out.contains(&prepare("mic-1")), "{out:?}");
}

#[test]
fn reprepare_after_read_failure_but_not_after_write_failure() {
    let t = Instant::now();
    let read = AudioError::Backend {
        op: "read",
        code: -1,
    };
    let write = AudioError::Io {
        op: "wav_write",
        kind: std::io::ErrorKind::Other,
    };
    for (error, needs_prepare) in [(read, true), (write, false)] {
        let mut c = live_ctl(t);
        c.handle(
            t,
            Input::Recorder(RecorderEvent::Interrupted {
                duration_ms: 5,
                error,
            }),
        );
        c.handle(t + Duration::from_secs(2), Input::Tick);
        let out = start_flow(&mut c, t + Duration::from_secs(3));
        assert_eq!(out.contains(&prepare("mic-1")), needs_prepare, "{out:?}");
    }
}

#[test]
fn widget_is_never_shown_with_focus() {
    // By construction: ShowWidget is the only widget effect that shows it, and the
    // runtime maps it to a no-activate show. No effect asks to focus the widget.
    let t = Instant::now();
    let mut c = ctl();
    let all = start_flow(&mut c, t);
    assert_eq!(count(&all, |e| *e == Effect::ShowWidget), 1);
}

#[test]
fn stale_prepare_answer_is_not_credited_to_another_device() {
    let t = Instant::now();
    let mut c = ctl();
    // A background Prepare for mic-1 is in flight…
    c.handle(t, Input::DeviceChanged);
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![prepare("mic-1")]
    );
    // …when the settings put mic-2 first and the hotkey selects it.
    let mut s = settings();
    s.microphones.insert(
        0,
        MicEntry {
            id: "mic-2".into(),
            last_name: "Webcam".into(),
            group: MicGroup::Preferred,
        },
    );
    c.handle(t, Input::SettingsApplied(Box::new(s), Vec::new()));
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic(), other()])),
        vec![Effect::ShowWidget, prepare("mic-2")]
    );
    // mic-1's answer arrives first: no job yet.
    assert!(c.handle(t, prepared()).is_empty());
    assert!(matches!(c.phase(), RecPhase::Preparing { .. }));
    // mic-2's answer starts the job on mic-2.
    assert_eq!(
        c.handle(
            t,
            Input::Recorder(RecorderEvent::Prepared {
                device_name: "Webcam".into()
            })
        ),
        vec![Effect::CreateJob {
            device_name: "Webcam".into()
        }]
    );
}

#[test]
fn stale_prepare_error_does_not_abort_the_current_attempt() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::DeviceChanged);
    c.handle(t, Input::DevicesListed(vec![mic()])); // Prepare mic-1 in flight
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Error(AudioError::DeviceNotFound)),
    );
    // That failure is forgotten; the hotkey prepares again and records.
    let out = start_flow(&mut c, t);
    assert!(out.contains(&prepare("mic-1")), "{out:?}");
    assert_eq!(c.handle(t, prepared()), vec![create()]);
}

#[test]
fn a_recorder_that_is_gone_fails_the_attempt_with_prepares_in_flight() {
    let t = Instant::now();
    let mut s = settings();
    s.microphones.push(MicEntry {
        id: "mic-2".into(),
        last_name: "Webcam".into(),
        group: MicGroup::Preferred,
    });
    let mut c = Controller::new(s, Vec::new());
    // Only the second preferred microphone is connected: it is prepared in the
    // background. Then the first one returns and the hotkey prepares it.
    c.handle(t, Input::DeviceChanged);
    c.handle(t, Input::DevicesListed(vec![other()]));
    c.handle(t, Input::Hotkey);
    c.handle(t, Input::FreeBytes(PLENTY));
    let out = c.handle(t, Input::DevicesListed(vec![mic(), other()]));
    assert!(out.contains(&prepare("mic-1")), "{out:?}");
    assert!(matches!(c.phase(), RecPhase::Preparing { .. }));
    // A recorder that is gone answers once for all of them.
    let out = c.handle(
        t,
        Input::Recorder(RecorderEvent::Error(AudioError::RecorderGone)),
    );
    assert!(
        out.contains(&Effect::Notify(Notice::RecordingFailed(
            AudioError::RecorderGone
        ))),
        "{out:?}"
    );
    assert!(!matches!(c.phase(), RecPhase::Preparing { .. }));
}
#[test]
fn failed_start_after_discard_forces_a_new_prepare() {
    let t = Instant::now();
    let mut c = ctl();
    start_flow(&mut c, t);
    c.handle(t, prepared()); // Starting
    c.handle(t, Input::WidgetDiscard);
    assert!(
        c.handle(
            t,
            Input::Recorder(RecorderEvent::Error(AudioError::MicNotResponding))
        )
        .is_empty()
    );
    let out = start_flow(&mut c, t);
    assert!(out.contains(&prepare("mic-1")), "{out:?}");
}

#[test]
fn unplugged_prepared_device_is_prepared_again() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::DeviceChanged);
    c.handle(t, Input::DevicesListed(vec![mic()]));
    c.handle(t, prepared());
    // Unplugged: nothing preferred is connected.
    assert!(c.handle(t, Input::DevicesListed(vec![other()])).is_empty());
    // Plugged back in: prepared again.
    assert_eq!(
        c.handle(t, Input::DevicesListed(vec![mic()])),
        vec![prepare("mic-1")]
    );
}

#[test]
fn error_while_live_never_removes_the_job() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    assert!(
        c.handle(
            t,
            Input::Recorder(RecorderEvent::Error(AudioError::NotPrepared))
        )
        .is_empty()
    );
    assert!(matches!(c.phase(), RecPhase::Live { .. }));
}

#[test]
fn zero_length_ending_hides_instead_of_showing_saved() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    let ev = RecorderEvent::Stopped { duration_ms: 0 };
    assert_eq!(
        c.handle(t, Input::Recorder(ev.clone())),
        vec![Effect::CompleteJob(ev), Effect::HideWidget]
    );
    assert_eq!(c.phase(), &RecPhase::Idle);
}

#[test]
fn settings_are_readable_for_the_start_command() {
    let c = ctl();
    assert_eq!(c.settings().microphones[0].id, "mic-1");
}

/// An idle controller whose preferred microphone is prepared.
fn idle_prepared(t: Instant) -> Controller {
    let mut c = ctl();
    c.handle(t, Input::DevicesListed(vec![mic()]));
    c.handle(t, prepared());
    c
}

#[test]
fn a_test_needs_an_idle_controller_and_a_prepared_mic() {
    let t = Instant::now();
    assert_eq!(ctl().test_refusal(), Some(TestRefusal::NoMicrophone));
    let mut c = idle_prepared(t);
    assert_eq!(c.test_refusal(), None);
    c.handle(t, Input::TestStarted);
    assert_eq!(
        c.test_refusal(),
        Some(TestRefusal::Busy),
        "one test at a time"
    );
    assert_eq!(live_ctl(t).test_refusal(), Some(TestRefusal::Busy));
}

#[test]
fn a_test_may_start_while_saved_is_shown() {
    let t = Instant::now();
    let mut c = live_ctl(t);
    c.handle(t, Input::Hotkey);
    c.handle(
        t,
        Input::Recorder(RecorderEvent::Stopped { duration_ms: 900 }),
    );
    assert!(matches!(c.phase(), RecPhase::Saved { .. }));
    assert_eq!(
        c.test_refusal(),
        None,
        "the recorder is free while Saved shows"
    );
}

#[test]
fn hotkey_is_ignored_while_a_test_records() {
    let t = Instant::now();
    let mut c = idle_prepared(t);
    c.handle(t, Input::TestStarted);
    assert!(c.handle(t, Input::Hotkey).is_empty());
    assert_eq!(c.phase(), &RecPhase::Idle);
    c.handle(t, Input::TestEnded { reprepare: false });
    assert_eq!(c.handle(t, Input::Hotkey), vec![Effect::CheckFreeSpace]);
}

#[test]
fn device_changes_during_a_test_wait_for_its_end() {
    let t = Instant::now();
    let mut c = idle_prepared(t);
    c.handle(t, Input::TestStarted);
    assert!(c.handle(t, Input::DeviceChanged).is_empty());
    assert_eq!(
        c.handle(t, Input::TestEnded { reprepare: false }),
        vec![Effect::ListDevices]
    );
}

#[test]
fn a_test_that_lost_the_mic_prepares_it_again() {
    let t = Instant::now();
    let mut c = idle_prepared(t);
    c.handle(t, Input::TestStarted);
    assert_eq!(
        c.handle(t, Input::TestEnded { reprepare: true }),
        vec![Effect::ListDevices]
    );
    let again = c.handle(t, Input::DevicesListed(vec![mic()]));
    assert_eq!(again, vec![prepare("mic-1")]);
}

#[test]
fn the_hotkey_only_says_the_queue_moves_while_it_does() {
    let t = Instant::now();
    let mut c = ctl();
    c.handle(t, Input::MoveStarted);
    assert!(c.is_moving());
    assert_eq!(
        c.handle(t, Input::Hotkey),
        vec![Effect::Notify(Notice::QueueMoving)]
    );
    assert!(c.phase().is_idle_or_saved());
    assert_eq!(c.test_refusal(), Some(TestRefusal::Busy));
    c.handle(t, Input::MoveEnded);
    let out = start_flow(&mut c, t);
    assert!(out.contains(&prepare("mic-1")), "{out:?}");
}
