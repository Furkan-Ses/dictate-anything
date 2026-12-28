use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, bail};
use evdev::{Device, EventSummary, KeyCode};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{COMMAND, Hotkey, Key};
use crate::platform::{Chord, KeyEdge};

/// Our own keyboard, never listened to.
pub(super) const VIRTUAL_NAME: &str = "dictate-anything virtual keyboard";
const RESCAN: Duration = Duration::from_secs(1);

const CODES: [(Key, KeyCode); 63] = {
    use Key::*;
    [
        (LeftCtrl, KeyCode::KEY_LEFTCTRL),
        (RightCtrl, KeyCode::KEY_RIGHTCTRL),
        (LeftAlt, KeyCode::KEY_LEFTALT),
        (RightAlt, KeyCode::KEY_RIGHTALT),
        (LeftShift, KeyCode::KEY_LEFTSHIFT),
        (RightShift, KeyCode::KEY_RIGHTSHIFT),
        (LeftSuper, KeyCode::KEY_LEFTMETA),
        (RightSuper, KeyCode::KEY_RIGHTMETA),
        (CapsLock, KeyCode::KEY_CAPSLOCK),
        (ScrollLock, KeyCode::KEY_SCROLLLOCK),
        (Pause, KeyCode::KEY_PAUSE),
        (Menu, KeyCode::KEY_COMPOSE),
        (Insert, KeyCode::KEY_INSERT),
        (Space, KeyCode::KEY_SPACE),
        (Tab, KeyCode::KEY_TAB),
        (Enter, KeyCode::KEY_ENTER),
        (Backspace, KeyCode::KEY_BACKSPACE),
        (Delete, KeyCode::KEY_DELETE),
        (Home, KeyCode::KEY_HOME),
        (End, KeyCode::KEY_END),
        (PageUp, KeyCode::KEY_PAGEUP),
        (PageDown, KeyCode::KEY_PAGEDOWN),
        (Up, KeyCode::KEY_UP),
        (Down, KeyCode::KEY_DOWN),
        (Left, KeyCode::KEY_LEFT),
        (Right, KeyCode::KEY_RIGHT),
        (Escape, KeyCode::KEY_ESC),
        (Letter(b'a'), KeyCode::KEY_A),
        (Letter(b'b'), KeyCode::KEY_B),
        (Letter(b'c'), KeyCode::KEY_C),
        (Letter(b'd'), KeyCode::KEY_D),
        (Letter(b'e'), KeyCode::KEY_E),
        (Letter(b'f'), KeyCode::KEY_F),
        (Letter(b'g'), KeyCode::KEY_G),
        (Letter(b'h'), KeyCode::KEY_H),
        (Letter(b'i'), KeyCode::KEY_I),
        (Letter(b'j'), KeyCode::KEY_J),
        (Letter(b'k'), KeyCode::KEY_K),
        (Letter(b'l'), KeyCode::KEY_L),
        (Letter(b'm'), KeyCode::KEY_M),
        (Letter(b'n'), KeyCode::KEY_N),
        (Letter(b'o'), KeyCode::KEY_O),
        (Letter(b'p'), KeyCode::KEY_P),
        (Letter(b'q'), KeyCode::KEY_Q),
        (Letter(b'r'), KeyCode::KEY_R),
        (Letter(b's'), KeyCode::KEY_S),
        (Letter(b't'), KeyCode::KEY_T),
        (Letter(b'u'), KeyCode::KEY_U),
        (Letter(b'v'), KeyCode::KEY_V),
        (Letter(b'w'), KeyCode::KEY_W),
        (Letter(b'x'), KeyCode::KEY_X),
        (Letter(b'y'), KeyCode::KEY_Y),
        (Letter(b'z'), KeyCode::KEY_Z),
        (Digit(0), KeyCode::KEY_0),
        (Digit(1), KeyCode::KEY_1),
        (Digit(2), KeyCode::KEY_2),
        (Digit(3), KeyCode::KEY_3),
        (Digit(4), KeyCode::KEY_4),
        (Digit(5), KeyCode::KEY_5),
        (Digit(6), KeyCode::KEY_6),
        (Digit(7), KeyCode::KEY_7),
        (Digit(8), KeyCode::KEY_8),
        (Digit(9), KeyCode::KEY_9),
    ]
};

pub(super) fn key_code(key: Key) -> Option<KeyCode> {
    match key {
        // F1 to F10 are 59.., F11 and F12 are 87.., F13 to F24 are 183..
        Key::F(n @ 1..=10) => Some(KeyCode::new(58 + u16::from(n))),
        Key::F(n @ 11..=12) => Some(KeyCode::new(76 + u16::from(n))),
        Key::F(n) => Some(KeyCode::new(170 + u16::from(n))),
        _ => CODES.iter().find(|(k, _)| *k == key).map(|(_, c)| *c),
    }
}

fn key_of(code: KeyCode) -> Key {
    CODES
        .iter()
        .find(|(_, c)| *c == code)
        .map(|(k, _)| *k)
        .or_else(|| (1..=24).map(Key::F).find(|&f| key_code(f) == Some(code)))
        .unwrap_or(Key::Other)
}

/// The codes of every key that can be part of the hotkey.
pub(super) fn codes(hotkey: Hotkey) -> Vec<KeyCode> {
    hotkey.keys().filter_map(key_code).collect()
}

/// Changes when a device node is replaced or its permissions change.
type Stamp = (u64, i64, i64);

fn event_nodes() -> Vec<(PathBuf, Stamp)> {
    let Ok(dir) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((e.path(), (m.ino(), m.ctime(), m.ctime_nsec())))
        })
        .collect()
}

/// Made through uinput (a key remapper), not real hardware.
fn is_virtual(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| std::fs::canonicalize(Path::new("/sys/class/input").join(n)).ok())
        .is_some_and(|p| p.starts_with("/sys/devices/virtual/input"))
}

pub(super) struct Keyboard {
    pub device: Device,
    pub remapped: bool,
}

impl Keyboard {
    pub fn holds(&self, key: KeyCode) -> bool {
        self.device.get_key_state().is_ok_and(|s| s.contains(key))
    }
}

/// Open devices that have one of some keys, for asking what is held right now.
pub(super) struct Keyboards {
    wanted: Vec<KeyCode>,
    open: HashMap<PathBuf, (Stamp, Option<Keyboard>)>,
}

impl Keyboards {
    pub fn new(wanted: Vec<KeyCode>) -> Self {
        Self {
            wanted,
            open: HashMap::new(),
        }
    }

    /// Picks up plugged and unplugged devices.
    pub fn refresh(&mut self) {
        let nodes = event_nodes();
        self.open.retain(|p, _| nodes.iter().any(|(n, _)| n == p));
        for (path, stamp) in nodes {
            if self.open.get(&path).is_some_and(|(s, _)| *s == stamp) {
                continue;
            }
            let keyboard = Device::open(&path)
                .ok()
                .filter(|d| has_key(d, &self.wanted))
                .map(|device| Keyboard {
                    device,
                    remapped: is_virtual(&path),
                });
            self.open.insert(path, (stamp, keyboard));
        }
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Keyboard> {
        self.open.values_mut().filter_map(|(_, k)| k.as_mut())
    }
}

fn has_key(device: &Device, wanted: &[KeyCode]) -> bool {
    device.name() != Some(VIRTUAL_NAME)
        && device
            .supported_keys()
            .is_some_and(|k| wanted.iter().any(|&w| k.contains(w)))
}

/// Merges the keys of all devices, so a remapper's copy of a key counts once.
struct State {
    chord: Chord,
    real: Keyboards,
    /// Released by one device while a real keyboard still has them down.
    pending: Vec<Key>,
    polling: bool,
}

impl State {
    fn still_held(&mut self, key: Key) -> bool {
        let Some(code) = key_code(key) else {
            return false;
        };
        self.real.refresh();
        self.real.iter_mut().any(|k| !k.remapped && k.holds(code))
    }

    /// `still_held`: the release was only a copy, the finger is still down.
    fn release(&mut self, key: Key, still_held: bool) -> Option<KeyEdge> {
        if still_held {
            if !self.pending.contains(&key) {
                self.pending.push(key);
            }
            return None;
        }
        self.pending.retain(|k| *k != key);
        self.chord.event(key, false)
    }
}

#[derive(Clone)]
struct Watch {
    wanted: Arc<[KeyCode]>,
    keys: UnboundedSender<KeyEdge>,
    state: Arc<Mutex<State>>,
    seen: Arc<Mutex<HashMap<PathBuf, Stamp>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Watch {
    fn send(&self, edge: Option<KeyEdge>) {
        if let Some(edge) = edge {
            let _ = self.keys.send(edge);
        }
    }

    /// Returns how many new devices are watched and how many could not be opened.
    fn scan(&self) -> (usize, usize) {
        let nodes = event_nodes();
        let mut seen = lock(&self.seen);
        seen.retain(|p, _| nodes.iter().any(|(n, _)| n == p));
        let (mut watched, mut denied) = (0, 0);
        for (path, stamp) in nodes {
            if seen.get(&path) == Some(&stamp) {
                continue;
            }
            seen.insert(path.clone(), stamp);
            match Device::open(&path) {
                Ok(device) if has_key(&device, &self.wanted) => {
                    watched += 1;
                    let watch = self.clone();
                    std::thread::spawn(move || watch.read(path, device));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
                Err(e) => tracing::debug!("{}: {e}", path.display()),
            }
        }
        (watched, denied)
    }

    fn read(self, path: PathBuf, mut device: Device) {
        // What this device has down, to let go of it when the device goes away.
        let mut down = HashSet::new();
        while let Ok(events) = device.fetch_events() {
            for event in events {
                let EventSummary::Key(_, code, value) = event.destructure() else {
                    continue;
                };
                // Codes from 0x100 up to 0x160 are mouse and gamepad buttons.
                if (0x100..0x160).contains(&code.code()) {
                    continue;
                }
                let key = key_of(code);
                match value {
                    1 => {
                        down.insert(code);
                        let edge = lock(&self.state).chord.event(key, true);
                        self.send(edge);
                    }
                    0 => {
                        down.remove(&code);
                        self.release(key);
                    }
                    _ => {}
                }
            }
        }
        lock(&self.seen).remove(&path);
        drop(device);
        for code in down {
            self.release(key_of(code));
        }
    }

    fn release(&self, key: Key) {
        let mut state = lock(&self.state);
        if !state.chord.holds(key) {
            return;
        }
        let held = state.still_held(key);
        self.send(state.release(key, held));
        if held && !std::mem::replace(&mut state.polling, true) {
            drop(state);
            // A grabbing remapper sends nothing more once its copy is up, so ask the keyboard.
            let watch = self.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(15));
                    let mut state = lock(&watch.state);
                    for key in state.pending.clone() {
                        if !state.chord.holds(key) {
                            state.pending.retain(|k| *k != key);
                        } else if !state.still_held(key) {
                            watch.send(state.release(key, false));
                        }
                    }
                    if state.pending.is_empty() {
                        state.polling = false;
                        break;
                    }
                }
            });
        }
    }
}

/// Reports the push-to-talk key from a background thread, whichever app is focused.
/// Returns once the key is being watched, or the reason why it cannot be.
pub fn watch_keys(hotkey: Hotkey, keys: UnboundedSender<KeyEdge>) -> Result<()> {
    let wanted = codes(hotkey);
    let watch = Watch {
        wanted: wanted.clone().into(),
        keys,
        state: Arc::new(Mutex::new(State {
            chord: Chord::new(hotkey),
            real: Keyboards::new(wanted),
            pending: Vec::new(),
            polling: false,
        })),
        seen: Arc::default(),
    };
    let (watched, denied) = watch.scan();
    if watched == 0 && denied > 0 {
        bail!(
            "no permission to read the keyboard. Run `{COMMAND} doctor` and use the command it shows"
        );
    }
    if watched == 0 {
        tracing::warn!("no keyboard has {hotkey} yet; waiting for one");
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(RESCAN);
            watch.scan();
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remapped_copy_counts_once_and_its_early_release_is_ignored() {
        let mut state = State {
            chord: Chord::new("right_ctrl".parse().unwrap()),
            real: Keyboards::new(Vec::new()),
            pending: Vec::new(),
            polling: false,
        };
        let key = Key::RightCtrl;
        assert_eq!(state.chord.event(key, true), Some(KeyEdge::TriggerDown));
        assert_eq!(state.chord.event(key, true), None);
        assert_eq!(state.release(key, true), None);
        assert_eq!(state.release(key, false), Some(KeyEdge::TriggerUp));
        assert_eq!(state.release(key, false), None);
    }

    #[test]
    fn keys_have_the_kernel_codes_both_ways() {
        for (key, code) in [
            (Key::F(1), KeyCode::KEY_F1),
            (Key::F(10), KeyCode::KEY_F10),
            (Key::F(11), KeyCode::KEY_F11),
            (Key::F(13), KeyCode::KEY_F13),
            (Key::F(24), KeyCode::KEY_F24),
            (Key::Letter(b'q'), KeyCode::KEY_Q),
            (Key::Digit(0), KeyCode::KEY_0),
        ] {
            assert_eq!(key_code(key), Some(code));
            assert_eq!(key_of(code), key);
        }
        assert_eq!(key_of(KeyCode::KEY_COMMA), Key::Other);
    }
}
