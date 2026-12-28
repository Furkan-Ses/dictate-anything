//! Turns raw presses of the push-to-talk key into dictation commands:
//! hold to talk, tap twice for hands-free, tap once more to finish, Esc to cancel.

use std::time::{Duration, Instant};

use crate::platform::KeyEdge;

const HOLD: Duration = Duration::from_millis(180);
const DOUBLE_TAP: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// The key went down: start recording quietly, it may still be a normal key press.
    Prepare,
    /// It is a dictation: the key stayed down.
    Hold,
    /// It is a hands-free dictation.
    Lock,
    /// Finish and type.
    Commit,
    /// Throw the recording away.
    Discard,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Idle,
    Pressed(Instant),
    Tapped(Instant),
    Holding,
    Locked,
    /// Ignores everything until the key is up again.
    Spent,
}

#[derive(Debug)]
pub struct Gesture {
    state: State,
}

impl Default for Gesture {
    fn default() -> Self {
        Self { state: State::Idle }
    }
}

impl Gesture {
    pub fn on_key(&mut self, edge: KeyEdge, now: Instant) -> Option<Command> {
        use KeyEdge::{Escape, OtherDown, TriggerDown, TriggerUp};
        let (state, command) = match (self.state, edge) {
            (State::Idle, TriggerDown) => (State::Pressed(now), Some(Command::Prepare)),
            // Released late, but the timer has not fired yet.
            (State::Pressed(at), TriggerUp) if now.saturating_duration_since(at) >= HOLD => {
                (State::Idle, Some(Command::Commit))
            }
            (State::Pressed(_), TriggerUp) => (State::Tapped(now), None),
            (State::Tapped(_), TriggerDown) => (State::Locked, Some(Command::Lock)),
            // The key is part of a shortcut such as Ctrl+C.
            (State::Pressed(_) | State::Holding, OtherDown | Escape) => {
                (State::Spent, Some(Command::Discard))
            }
            (State::Tapped(_), OtherDown | Escape) => (State::Idle, Some(Command::Discard)),
            (State::Holding, TriggerUp) => (State::Idle, Some(Command::Commit)),
            (State::Locked, TriggerDown) => (State::Spent, Some(Command::Commit)),
            (State::Locked, Escape) => (State::Idle, Some(Command::Discard)),
            (State::Spent, TriggerUp) => (State::Idle, None),
            (state, _) => (state, None),
        };
        self.state = state;
        command
    }

    /// When `on_time` has something to decide.
    pub fn deadline(&self) -> Option<Instant> {
        match self.state {
            State::Pressed(at) => Some(at + HOLD),
            State::Tapped(at) => Some(at + DOUBLE_TAP),
            _ => None,
        }
    }

    pub fn on_time(&mut self, now: Instant) -> Option<Command> {
        if now < self.deadline()? {
            return None;
        }
        let (state, command) = match self.state {
            State::Pressed(_) => (State::Holding, Command::Hold),
            _ => (State::Idle, Command::Discard),
        };
        self.state = state;
        Some(command)
    }

    /// The dictation was started or ended by something other than the key.
    pub fn sync(&mut self, recording: bool) {
        self.state = if recording {
            State::Locked
        } else {
            State::Idle
        };
    }

    pub fn is_holding(&self) -> bool {
        matches!(self.state, State::Holding)
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyEdge::{Escape, OtherDown, TriggerDown, TriggerUp};

    /// Plays `(milliseconds, key)` and collects the commands, timers included.
    fn play(keys: &[(u64, KeyEdge)]) -> Vec<Command> {
        let start = Instant::now();
        let mut g = Gesture::default();
        let mut out = Vec::new();
        for (ms, key) in keys {
            let now = start + Duration::from_millis(*ms);
            while let Some(c) = g.on_time(now) {
                out.push(c);
            }
            out.extend(g.on_key(*key, now));
        }
        while let Some(at) = g.deadline() {
            out.extend(g.on_time(at));
        }
        out
    }

    #[test]
    fn hold_to_talk() {
        use Command::{Commit, Hold, Prepare};
        assert_eq!(
            play(&[(0, TriggerDown), (900, TriggerUp)]),
            [Prepare, Hold, Commit]
        );
    }

    #[test]
    fn double_tap_records_until_the_next_tap() {
        use Command::{Commit, Lock, Prepare};
        let keys = [
            (0, TriggerDown),
            (60, TriggerUp),
            (200, TriggerDown),
            (260, TriggerUp),
            (3000, OtherDown),
            (5000, TriggerDown),
            (5060, TriggerUp),
        ];
        assert_eq!(play(&keys), [Prepare, Lock, Commit]);
    }

    #[test]
    fn shortcuts_and_single_taps_type_nothing() {
        use Command::{Discard, Hold, Prepare};
        assert_eq!(
            play(&[(0, TriggerDown), (50, OtherDown), (90, TriggerUp)]),
            [Prepare, Discard]
        );
        assert_eq!(
            play(&[(0, TriggerDown), (400, OtherDown), (600, TriggerUp)]),
            [Prepare, Hold, Discard]
        );
        assert_eq!(
            play(&[(0, TriggerDown), (60, TriggerUp)]),
            [Prepare, Discard]
        );
    }

    #[test]
    fn escape_cancels_hands_free() {
        use Command::{Discard, Lock, Prepare};
        let keys = [
            (0, TriggerDown),
            (60, TriggerUp),
            (200, TriggerDown),
            (260, TriggerUp),
            (900, Escape),
        ];
        assert_eq!(play(&keys), [Prepare, Lock, Discard]);
    }
}
