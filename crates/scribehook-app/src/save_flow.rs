//! The decisions of saving and re-checking the settings, apart from their I/O: a save
//! that moves the queue to a new working folder first (§6.8a), a quit that waits for
//! such a move, and the periodic check of the saved settings. `App` runs the threads,
//! channels and windows; these say what to do next, so they are tested on their own.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use scribehook_core::jobs::store::is_work_dir_in_use;

use crate::i18n::T;
use crate::ui::main_window::MoveState;

/// How often a queue move refused during a recording is tried again once the recorder
/// looks idle (the controller may still be finishing the job).
pub const MOVE_RETRY: Duration = Duration::from_secs(1);
/// How often a running check or move is looked at (its answer comes without a repaint).
pub const MOVE_POLL: Duration = Duration::from_millis(100);

/// Where a save that moves the queue stands. `C` and `M` are the handles of the
/// running folder check and move (channels in the app).
enum Stage<C, M> {
    /// The new folder is being checked (a network drive is refused at once; whether it
    /// is writable is probed off the UI thread).
    Checking(C),
    /// The controller thread is moving the queue.
    Moving(M),
    /// Refused during a recording: tried again once the recorder is idle.
    AfterRecording { next_try: Instant },
}

/// What the running step waits for, to look for its answer.
pub enum Waiting<'a, C, M> {
    Check(&'a C),
    Move(&'a M),
    /// The end of a recording: nothing to look at, [`SaveFlow::on`] decides.
    Recording,
}

/// The answer of the running step, if one came.
#[derive(Debug)]
pub enum Answer {
    /// The folder check: whether the queue may go there (no answer: it may not).
    Usable(bool),
    /// The controller's answer to the move.
    Moved(std::io::Result<()>),
    /// The controller has ended (the app is quitting).
    Gone,
}

/// What the app does next for a save.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing more.
    Done,
    /// Nothing yet: look again after this long.
    PollAfter(Duration),
    /// Write the draft and apply it; report a written file with [`SaveFlow::saved`].
    Write,
    /// The save stops; the window says why.
    Refuse(T),
    /// Ask the controller to move the queue here; report with [`SaveFlow::moving`],
    /// or [`SaveFlow::abandon`] when it cannot be asked.
    Move(PathBuf),
}

/// A save of the main window's draft, from the click to the written file.
pub struct SaveFlow<C, M> {
    /// The folder a running save moves the queue to, and how far it got.
    pending: Option<(PathBuf, Stage<C, M>)>,
    /// The queue moved but the settings were not written: the window keeps the change
    /// unsaved until a save succeeds (a Revert then moves the queue back).
    unsaved_move: bool,
    /// Quit once the running move has answered (the controller thread is busy with it).
    quit_after_move: bool,
}

impl<C, M> Default for SaveFlow<C, M> {
    fn default() -> Self {
        Self {
            pending: None,
            unsaved_move: false,
            quit_after_move: false,
        }
    }
}

impl<C, M> SaveFlow<C, M> {
    /// A save was asked for, of a draft whose working folder is `to`. `refusal`: why
    /// saving over the settings file is not safe. `in_place`: `to` is the folder the
    /// queue runs from (not the saved one: they differ after a startup fallback or a
    /// move whose settings were not written). Otherwise `check` starts checking `to`.
    pub fn save(
        &mut self,
        refusal: Option<T>,
        to: PathBuf,
        in_place: bool,
        check: impl FnOnce(&Path) -> C,
    ) -> Step {
        if let Some(refusal) = refusal {
            return Step::Refuse(refusal);
        }
        if self.pending.is_some() {
            return Step::Done;
        }
        if in_place {
            return Step::Write;
        }
        // Checked here as well as by the live validation, whose result may lag the last
        // edit: a queue must never move to a network drive or an unwritable folder.
        let c = check(&to);
        self.pending = Some((to, Stage::Checking(c)));
        Step::PollAfter(Duration::ZERO)
    }

    /// What the running save waits for, if one runs.
    pub fn waiting(&self) -> Option<Waiting<'_, C, M>> {
        self.pending.as_ref().map(|(_, stage)| match stage {
            Stage::Checking(c) => Waiting::Check(c),
            Stage::Moving(m) => Waiting::Move(m),
            Stage::AfterRecording { .. } => Waiting::Recording,
        })
    }

    /// Takes `answer` (`None`: none came yet) of the running step. `idle`: nothing is
    /// recorded. `is_saved`: whether a folder is the saved one (a refused new folder
    /// stops the save; the saved one, unusable and unchanged, lets the rest be saved
    /// while the queue stays where it runs).
    pub fn on(
        &mut self,
        answer: Option<Answer>,
        idle: bool,
        now: Instant,
        is_saved: impl FnOnce(&Path) -> bool,
    ) -> Step {
        let Some((to, stage)) = self.pending.take() else {
            return Step::Done;
        };
        match (stage, answer) {
            (Stage::AfterRecording { next_try }, _) => {
                // The controller accepts a move once nothing is recorded.
                if idle && now >= next_try {
                    Step::Move(to)
                } else {
                    self.pending = Some((to, Stage::AfterRecording { next_try }));
                    Step::PollAfter(MOVE_RETRY)
                }
            }
            (stage, None) => {
                self.pending = Some((to, stage));
                Step::PollAfter(MOVE_POLL)
            }
            (Stage::Checking(_), Some(Answer::Usable(true))) => Step::Move(to),
            (Stage::Checking(_), Some(_)) => {
                if is_saved(&to) {
                    Step::Write
                } else {
                    Step::Refuse(T::WorkDirRejected)
                }
            }
            (Stage::Moving(_), Some(Answer::Moved(Ok(())))) => {
                // Until the settings say so, the window shows the move as unsaved.
                self.unsaved_move = true;
                Step::Write
            }
            (Stage::Moving(_), Some(Answer::Moved(Err(e))))
                if e.kind() == std::io::ErrorKind::ResourceBusy =>
            {
                let next_try = now + MOVE_RETRY;
                self.pending = Some((to, Stage::AfterRecording { next_try }));
                Step::PollAfter(MOVE_RETRY)
            }
            (Stage::Moving(_), Some(Answer::Moved(Err(e)))) if is_work_dir_in_use(&e) => {
                tracing::warn!("queue not moved: the folder is used by another process");
                Step::Refuse(T::WorkDirInUse)
            }
            (Stage::Moving(_), Some(Answer::Moved(Err(e)))) => {
                tracing::warn!(kind = ?e.kind(), "queue not moved; settings not saved");
                Step::Refuse(T::MoveFailed)
            }
            // The controller has ended: the app is quitting.
            (Stage::Moving(_), Some(_)) => Step::Done,
        }
    }

    /// The controller was asked to move the queue to `to` ([`Step::Move`]).
    pub fn moving(&mut self, to: PathBuf, m: M) {
        self.pending = Some((to, Stage::Moving(m)));
    }

    /// The move could not be asked for (the controller has ended): the save stops.
    pub fn abandon(&mut self) {
        self.pending = None;
    }

    /// The settings file was written: nothing is unsaved any more.
    pub fn saved(&mut self) {
        self.unsaved_move = false;
    }

    /// The window cancelled the move waiting for the end of a recording.
    pub fn cancel(&mut self) {
        if matches!(self.pending, Some((_, Stage::AfterRecording { .. }))) {
            self.pending = None;
        }
    }

    /// What the window shows of a running save.
    pub fn state(&self) -> Option<MoveState> {
        self.pending.as_ref().map(|(_, stage)| match stage {
            Stage::Checking(_) | Stage::Moving(_) => MoveState::Moving,
            Stage::AfterRecording { .. } => MoveState::AfterRecording,
        })
    }

    /// The queue moved but the settings were not written.
    pub fn unsaved_move(&self) -> bool {
        self.unsaved_move
    }

    /// A move is being checked or run: a quit waits for its answer.
    pub fn move_running(&self) -> bool {
        matches!(
            self.pending,
            Some((_, Stage::Checking(_) | Stage::Moving(_)))
        )
    }

    /// A quit was decided: whether it waits for the running move (and then follows by
    /// itself, see [`Self::quit_due`]) instead of running now.
    pub fn quit_waits(&mut self) -> bool {
        self.quit_after_move |= self.move_running();
        self.quit_after_move
    }

    /// A quit that waited for a move is due now (once).
    pub fn quit_due(&mut self) -> bool {
        let due = self.quit_after_move && !self.move_running();
        if due {
            self.quit_after_move = false;
        }
        due
    }
}

/// The check of the saved settings, run again every `every` (a folder or a stored
/// secret can change outside the app), one at a time. `H` is the running check's
/// handle (a channel in the app).
pub struct Revalidator<H> {
    running: Option<H>,
    next: Instant,
    every: Duration,
}

impl<H> Revalidator<H> {
    /// The first check is due `every` after `now`.
    pub fn new(now: Instant, every: Duration) -> Self {
        Self {
            running: None,
            next: now + every,
            every,
        }
    }

    /// The first check is due at `now`, then every `every`.
    pub fn due_now(now: Instant, every: Duration) -> Self {
        Self {
            next: now,
            ..Self::new(now, every)
        }
    }

    /// Whether a check should start now: none runs, and one is `wanted` or due.
    pub fn should_start(&self, now: Instant, wanted: bool) -> bool {
        self.running.is_none() && (wanted || now >= self.next)
    }

    /// A check started (`None`: it could not be); the next is due `every` from now.
    pub fn started(&mut self, now: Instant, check: Option<H>) {
        self.next = now + self.every;
        self.running = check;
    }

    /// The running check, to look for its answer.
    pub fn running(&self) -> Option<&H> {
        self.running.as_ref()
    }

    /// The running check answered or ended.
    pub fn finished(&mut self) {
        self.running = None;
    }

    /// The settings were saved: a check of the old ones is dropped (its result would
    /// bring them back), the next periodic one is `every` from now.
    pub fn saved(&mut self, now: Instant) {
        self.running = None;
        self.next = now + self.every;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Flow = SaveFlow<&'static str, &'static str>;

    fn dir() -> PathBuf {
        PathBuf::from("new-folder")
    }

    /// A save into a new folder, checked and moving.
    fn moving(now: Instant) -> Flow {
        let mut f = Flow::default();
        assert_eq!(
            f.save(None, dir(), false, |_| "check"),
            Step::PollAfter(Duration::ZERO)
        );
        assert_eq!(
            f.on(Some(Answer::Usable(true)), true, now, |_| false),
            Step::Move(dir())
        );
        f.moving(dir(), "move");
        f
    }

    #[test]
    fn a_save_in_place_writes_at_once_and_a_refusal_stops_it() {
        let mut f = Flow::default();
        assert_eq!(f.save(None, dir(), true, |_| unreachable!()), Step::Write);
        assert_eq!(
            f.save(Some(T::SaveFailedFile), dir(), true, |_| unreachable!()),
            Step::Refuse(T::SaveFailedFile)
        );
        assert!(f.state().is_none());
    }

    #[test]
    fn a_new_folder_is_checked_then_moved_to_then_written() {
        let now = Instant::now();
        let mut f = moving(now);
        assert_eq!(f.state(), Some(MoveState::Moving));
        assert!(matches!(f.waiting(), Some(Waiting::Move(&"move"))));
        assert_eq!(f.on(None, true, now, |_| false), Step::PollAfter(MOVE_POLL));
        assert_eq!(
            f.on(Some(Answer::Moved(Ok(()))), true, now, |_| false),
            Step::Write
        );
        assert!(f.unsaved_move(), "unsaved until the file is written");
        f.saved();
        assert!(!f.unsaved_move());
        assert!(f.state().is_none());
    }

    #[test]
    fn a_second_save_while_one_runs_does_nothing() {
        let mut f = moving(Instant::now());
        assert_eq!(f.save(None, dir(), false, |_| unreachable!()), Step::Done);
        assert!(f.move_running());
    }

    #[test]
    fn a_refused_new_folder_stops_the_save_but_the_saved_one_lets_the_rest_be_saved() {
        let now = Instant::now();
        let mut f = Flow::default();
        f.save(None, dir(), false, |_| "check");
        assert_eq!(
            f.on(Some(Answer::Usable(false)), true, now, |_| false),
            Step::Refuse(T::WorkDirRejected)
        );
        f.save(None, dir(), false, |_| "check");
        assert_eq!(f.on(Some(Answer::Gone), true, now, |_| true), Step::Write);
        assert!(f.state().is_none());
    }

    #[test]
    fn a_move_refused_by_a_recording_runs_once_the_recorder_is_idle() {
        let now = Instant::now();
        let mut f = moving(now);
        let busy = std::io::Error::from(std::io::ErrorKind::ResourceBusy);
        assert_eq!(
            f.on(Some(Answer::Moved(Err(busy))), true, now, |_| false),
            Step::PollAfter(MOVE_RETRY)
        );
        assert_eq!(f.state(), Some(MoveState::AfterRecording));
        assert!(!f.move_running(), "a quit does not wait for a recording");
        let later = now + MOVE_RETRY;
        assert_eq!(
            f.on(None, false, later, |_| false),
            Step::PollAfter(MOVE_RETRY)
        );
        assert_eq!(
            f.on(None, true, now, |_| false),
            Step::PollAfter(MOVE_RETRY),
            "not before the retry"
        );
        assert_eq!(f.on(None, true, later, |_| false), Step::Move(dir()));
    }

    #[test]
    fn a_failed_move_keeps_the_draft_unsaved_and_a_cancel_drops_a_waiting_one() {
        let now = Instant::now();
        let mut f = moving(now);
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            f.on(Some(Answer::Moved(Err(denied))), true, now, |_| false),
            Step::Refuse(T::MoveFailed)
        );
        assert!(!f.unsaved_move());

        let mut f = moving(now);
        f.cancel();
        assert!(f.move_running(), "a running move is not cancelled");
        let busy = std::io::Error::from(std::io::ErrorKind::ResourceBusy);
        f.on(Some(Answer::Moved(Err(busy))), true, now, |_| false);
        f.cancel();
        assert!(f.state().is_none());
    }

    #[test]
    fn a_folder_another_process_uses_is_refused_as_such() {
        let now = Instant::now();
        let mut f = moving(now);
        let in_use = std::io::Error::other(scribehook_core::jobs::store::WorkDirInUse);
        assert_eq!(
            f.on(Some(Answer::Moved(Err(in_use))), true, now, |_| false),
            Step::Refuse(T::WorkDirInUse)
        );
        assert!(!f.unsaved_move());
    }

    #[test]
    fn a_quit_during_a_move_follows_its_answer_once() {
        let now = Instant::now();
        let mut f = moving(now);
        assert!(f.quit_waits());
        assert!(!f.quit_due(), "the move still runs");
        f.on(Some(Answer::Moved(Ok(()))), true, now, |_| false);
        assert!(f.quit_due());
        assert!(!f.quit_due(), "once");
        assert!(!f.quit_waits(), "nothing runs: quit now");
    }

    #[test]
    fn a_quit_also_follows_a_move_whose_controller_ended() {
        let now = Instant::now();
        let mut f = moving(now);
        assert!(f.quit_waits());
        assert_eq!(f.on(Some(Answer::Gone), true, now, |_| false), Step::Done);
        assert!(f.quit_due());
    }

    #[test]
    fn checks_run_one_at_a_time_when_due_or_wanted() {
        let now = Instant::now();
        let every = Duration::from_secs(300);
        let mut r = Revalidator::new(now, every);
        assert!(!r.should_start(now, false));
        assert!(r.should_start(now, true));
        assert!(r.should_start(now + every, false));
        r.started(now, Some(1));
        assert!(!r.should_start(now + every, true), "one at a time");
        assert_eq!(r.running(), Some(&1));
        r.finished();
        assert!(!r.should_start(now + every / 2, false));
        assert!(r.should_start(now + every, false));
    }

    #[test]
    fn a_save_drops_the_check_of_the_old_settings_and_restarts_the_period() {
        let now = Instant::now();
        let every = Duration::from_secs(300);
        let mut r = Revalidator::new(now, every);
        r.started(now, Some(1));
        let later = now + every / 2;
        r.saved(later);
        assert!(r.running().is_none());
        assert!(!r.should_start(now + every, false));
        assert!(r.should_start(later + every, false));
    }

    #[test]
    fn a_check_that_could_not_start_waits_for_the_next_period() {
        let now = Instant::now();
        let every = Duration::from_secs(300);
        let mut r = Revalidator::<u8>::new(now, every);
        r.started(now + every, None);
        assert!(!r.should_start(now + every, false));
        assert!(
            r.should_start(now + every, true),
            "a wanted one may try again"
        );
    }
}
