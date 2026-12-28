//! Everything that differs between Linux, macOS and Windows: the global key, typing into the
//! focused app, starting at login, and what the system must allow. Each system has one file with
//! the same functions.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

use crate::config::{Hotkey, Key};

/// Turns presses and releases of single keys into the events of one hotkey. It neither
/// allocates nor blocks, so it can be called from a keyboard hook.
#[derive(Debug, Clone, Copy)]
pub struct Chord {
    hotkey: Hotkey,
    /// The modifiers and hotkey keys that are down: eight modifiers and four other keys at most.
    held: [Option<Key>; 12],
    active: bool,
    /// A key whose press completed the hotkey and was kept from the app, until it is released.
    kept: Option<Key>,
    swallow: bool,
}

impl Chord {
    pub fn new(hotkey: Hotkey) -> Self {
        Self {
            hotkey,
            held: [None; 12],
            active: false,
            kept: None,
            swallow: false,
        }
    }

    /// Takes one key going down or up. A repeat may be passed as another `down`; only keys
    /// outside the hotkey that are not modifiers then report `Escape` or `OtherDown` again.
    pub fn event(&mut self, key: Key, down: bool) -> Option<KeyEdge> {
        self.swallow = self.kept == Some(key);
        if self.swallow && !down {
            self.kept = None;
        }
        let part = self.hotkey.keys().any(|k| k == key);
        let other = down.then_some(if key == Key::Escape {
            KeyEdge::Escape
        } else {
            KeyEdge::OtherDown
        });
        if !part && !key.is_modifier() {
            return other;
        }
        let slot = self.held.iter().position(|h| *h == Some(key));
        match (down, slot) {
            (true, None) => {
                if let Some(free) = self.held.iter_mut().find(|h| h.is_none()) {
                    *free = Some(key);
                }
            }
            (false, Some(i)) => self.held[i] = None,
            _ => return None,
        }
        let complete = self
            .hotkey
            .parts()
            .all(|p| p.keys().iter().any(|&k| self.holds(k)));
        if !down {
            let ended = self.active && !complete;
            self.active &= complete;
            return ended.then_some(KeyEdge::TriggerUp);
        }
        if !part {
            return other;
        }
        let extra = self.held().any(|h| self.hotkey.keys().all(|k| k != h));
        if !complete || extra || self.active {
            return None;
        }
        self.active = true;
        if !key.is_modifier() {
            self.kept = Some(key);
            self.swallow = true;
        }
        Some(KeyEdge::TriggerDown)
    }

    /// Whether the last key given to `event` belongs to the press that completed the hotkey
    /// (also its repeats and its release) and so should not reach the focused app.
    pub fn swallows(&self) -> bool {
        self.swallow
    }

    /// The keys it believes are down, for finding releases the system never reported.
    pub fn held(&self) -> impl Iterator<Item = Key> + '_ {
        self.held.iter().copied().flatten()
    }

    pub fn holds(&self, key: Key) -> bool {
        self.held.contains(&Some(key))
    }
}

/// A key event that matters for dictation. Key repeats are never reported, and neither are the
/// key presses this program makes itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEdge {
    TriggerDown,
    TriggerUp,
    Escape,
    /// Any other key went down.
    OtherDown,
}

/// One line of `doctor`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
    /// The exact command or click that fixes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Check {
    pub fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            ok: true,
            detail: detail.into(),
            fix: None,
        }
    }

    pub fn failed(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            ok: false,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::{Escape as Esc, LeftCtrl, LeftShift, LeftSuper, RightCtrl, Space};
    use KeyEdge::{Escape, OtherDown, TriggerDown, TriggerUp};

    fn chord(hotkey: &str) -> Chord {
        Chord::new(hotkey.parse().unwrap())
    }

    /// Plays presses (`true`) and releases and collects what comes out.
    fn play(chord: &mut Chord, keys: &[(Key, bool)]) -> Vec<KeyEdge> {
        keys.iter()
            .filter_map(|&(k, down)| chord.event(k, down))
            .collect()
    }

    #[test]
    fn a_combination_completes_in_any_order_and_ends_with_any_part() {
        for [first, second] in [[LeftCtrl, LeftSuper], [LeftSuper, RightCtrl]] {
            let mut c = chord("ctrl+super");
            assert_eq!(play(&mut c, &[(first, true)]), []);
            assert_eq!(play(&mut c, &[(second, true)]), [TriggerDown]);
            assert_eq!(play(&mut c, &[(first, false)]), [TriggerUp]);
            assert_eq!(play(&mut c, &[(second, false)]), []);
        }
    }

    #[test]
    fn a_modifier_outside_the_hotkey_blocks_it() {
        let mut c = chord("right_ctrl");
        assert_eq!(
            play(&mut c, &[(LeftShift, true), (RightCtrl, true)]),
            [OtherDown]
        );
        let mut c = chord("right_ctrl");
        assert_eq!(
            play(&mut c, &[(RightCtrl, true), (LeftShift, true)]),
            [TriggerDown, OtherDown]
        );
    }

    #[test]
    fn tapping_the_last_key_again_gives_a_second_press() {
        let mut c = chord("ctrl+space");
        let keys = [
            (LeftCtrl, true),
            (Space, true),
            (Space, false),
            (Space, true),
            (LeftCtrl, false),
        ];
        assert_eq!(
            play(&mut c, &keys),
            [TriggerDown, TriggerUp, TriggerDown, TriggerUp]
        );
    }

    #[test]
    fn repeats_change_nothing_and_other_keys_are_reported() {
        let mut c = chord("f9");
        let f9 = Key::F(9);
        assert_eq!(play(&mut c, &[(f9, true), (f9, true)]), [TriggerDown]);
        assert_eq!(
            play(&mut c, &[(Key::Other, true), (Esc, true), (Esc, false)]),
            [OtherDown, Escape]
        );
        assert_eq!(play(&mut c, &[(f9, false), (f9, false)]), [TriggerUp]);
    }

    #[test]
    fn only_the_completing_key_is_kept_from_the_app_until_it_is_up() {
        let mut c = chord("ctrl+space");
        let mut swallowed = |key, down| {
            c.event(key, down);
            c.swallows()
        };
        // Space on its own is typed.
        assert!(!swallowed(Space, true));
        assert!(!swallowed(Space, false));
        assert!(!swallowed(LeftCtrl, true));
        assert!(swallowed(Space, true));
        assert!(swallowed(Space, true));
        assert!(!swallowed(LeftCtrl, false));
        assert!(swallowed(Space, true));
        assert!(swallowed(Space, false));
        assert!(!swallowed(Space, true));
    }

    #[test]
    fn a_hotkey_completed_by_a_modifier_swallows_nothing() {
        let mut c = chord("ctrl+super");
        c.event(LeftCtrl, true);
        assert_eq!(c.event(LeftSuper, true), Some(TriggerDown));
        assert!(!c.swallows());
    }
}
