//! Locks the vault after a while without keys or mouse, and when the
//! computer sleeps. Times are wall-clock: the monotonic clock can stop while
//! the machine sleeps.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui::prelude::*;
use gpui::{canvas, App, DispatchPhase, MouseDownEvent, MouseMoveEvent, ScrollWheelEvent, Window};

use crate::preferences::Preferences;

pub const CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// How long unsaved work holds back a lock on sleep when "Lock after" is off.
const DEFAULT_GRACE: Duration = Duration::from_secs(5 * 60);

pub struct AutoLock {
    last_activity: Rc<Cell<SystemTime>>,
    /// The computer slept, and the vault has not been locked since.
    slept_at: Option<SystemTime>,
}

impl AutoLock {
    /// Every key press counts, in dialogs and on the lock screen too.
    pub fn new(cx: &mut App) -> Self {
        let last_activity = Rc::new(Cell::new(SystemTime::now()));
        let pressed = last_activity.clone();
        cx.intercept_keystrokes(move |_, _, _| pressed.set(SystemTime::now()))
            .detach();
        Self {
            last_activity,
            slept_at: None,
        }
    }

    /// The vault was just opened.
    pub fn restart(&mut self) {
        self.last_activity.set(SystemTime::now());
        self.slept_at = None;
    }

    /// Not while the setting is off: switched on later, it would lock at once.
    pub fn note_sleep(&mut self, cx: &App) {
        if Preferences::is_locked_on_sleep(cx) {
            self.slept_at.get_or_insert_with(SystemTime::now);
        }
    }

    pub fn is_due(&self, has_unsaved_work: bool, cx: &App) -> bool {
        let now = SystemTime::now();
        // The clock was set back: the time before that is not known.
        if self.last_activity.get() > now {
            self.last_activity.set(now);
        }
        let since = |at: SystemTime| now.duration_since(at).unwrap_or_default();
        let slept = self
            .slept_at
            .filter(|_| Preferences::is_locked_on_sleep(cx))
            .map(since);
        is_lock_due(
            Preferences::lock_after(cx).duration(),
            since(self.last_activity.get()),
            slept,
            has_unsaved_work,
        )
    }

    /// An invisible element that sees every mouse event of the window.
    pub fn mouse_watch(&self) -> impl IntoElement {
        let last_activity = self.last_activity.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                watch::<MouseMoveEvent>(&last_activity, window);
                watch::<MouseDownEvent>(&last_activity, window);
                watch::<ScrollWheelEvent>(&last_activity, window);
            },
        )
        .absolute()
        .size_0()
    }
}

fn watch<E: gpui::MouseEvent>(last_activity: &Rc<Cell<SystemTime>>, window: &mut Window) {
    let last_activity = last_activity.clone();
    // The first phase, before anything can stop the event.
    window.on_mouse_event(move |_: &E, phase, _, _| {
        if phase == DispatchPhase::Capture {
            last_activity.set(SystemTime::now());
        }
    });
}

/// `slept` is the time since the computer went to sleep. Unsaved work gets
/// one more period, then the lock wins.
fn is_lock_due(
    lock_after: Option<Duration>,
    idle: Duration,
    slept: Option<Duration>,
    has_unsaved_work: bool,
) -> bool {
    let grace = match has_unsaved_work {
        true => lock_after.unwrap_or(DEFAULT_GRACE),
        false => Duration::ZERO,
    };
    let is_idle_too_long = lock_after.is_some_and(|period| idle >= period + grace);
    is_idle_too_long || slept.is_some_and(|slept| slept >= grace)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn minutes(count: u64) -> Duration {
        Duration::from_secs(count * 60)
    }

    #[test]
    fn locks_after_the_period_without_activity() {
        let is_due = |idle| is_lock_due(Some(minutes(15)), idle, None, false);
        assert!(!is_due(Duration::ZERO));
        assert!(!is_due(minutes(15) - Duration::from_secs(1)));
        assert!(is_due(minutes(15)));
        // The computer slept through the night.
        assert!(is_due(minutes(600)));
    }

    #[test]
    fn never_means_never() {
        assert!(!is_lock_due(None, minutes(10_000), None, false));
        assert!(!is_lock_due(None, minutes(10_000), None, true));
    }

    #[test]
    fn unsaved_work_gets_one_more_period() {
        let is_due = |idle| is_lock_due(Some(minutes(5)), idle, None, true);
        assert!(!is_due(minutes(5)));
        assert!(!is_due(minutes(10) - Duration::from_secs(1)));
        assert!(is_due(minutes(10)));
    }

    #[test]
    fn a_sleep_locks_at_once_unless_work_is_unsaved() {
        let slept = |lock_after, slept, is_unsaved| {
            is_lock_due(lock_after, Duration::ZERO, Some(slept), is_unsaved)
        };
        assert!(slept(None, Duration::ZERO, false));
        assert!(slept(Some(minutes(60)), Duration::ZERO, false));

        assert!(!slept(None, minutes(4), true));
        assert!(slept(None, minutes(5), true));
        assert!(!slept(Some(minutes(15)), minutes(14), true));
        assert!(slept(Some(minutes(15)), minutes(15), true));
    }
}
