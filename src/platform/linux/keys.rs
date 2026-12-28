use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Result, bail};
use evdev::{Device, EventSummary, KeyCode};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::{COMMAND, Trigger};
use crate::platform::KeyEdge;

/// Our own keyboard, never listened to.
pub(super) const VIRTUAL_NAME: &str = "dictate-anything virtual keyboard";
const RESCAN: Duration = Duration::from_secs(1);

pub(super) fn key_code(trigger: Trigger) -> KeyCode {
    match trigger {
        Trigger::LeftCtrl => KeyCode::KEY_LEFTCTRL,
        Trigger::RightCtrl => KeyCode::KEY_RIGHTCTRL,
        Trigger::LeftAlt => KeyCode::KEY_LEFTALT,
        Trigger::RightAlt => KeyCode::KEY_RIGHTALT,
        Trigger::LeftSuper => KeyCode::KEY_LEFTMETA,
        Trigger::RightSuper => KeyCode::KEY_RIGHTMETA,
        Trigger::CapsLock => KeyCode::KEY_CAPSLOCK,
        Trigger::ScrollLock => KeyCode::KEY_SCROLLLOCK,
        Trigger::Pause => KeyCode::KEY_PAUSE,
        Trigger::Menu => KeyCode::KEY_COMPOSE,
        // F1 to F10 are 59.., F11 and F12 are 87.., F13 to F24 are 183..
        Trigger::F(n @ 1..=10) => KeyCode::new(58 + u16::from(n)),
        Trigger::F(n @ 11..=12) => KeyCode::new(76 + u16::from(n)),
        Trigger::F(n) => KeyCode::new(170 + u16::from(n)),
    }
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

/// Open devices that have a given key, for asking what is held right now.
pub(super) struct Keyboards {
    wanted: KeyCode,
    open: HashMap<PathBuf, (Stamp, Option<Keyboard>)>,
}

impl Keyboards {
    pub fn new(wanted: KeyCode) -> Self {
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
                .filter(|d| has_key(d, self.wanted))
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

fn has_key(device: &Device, key: KeyCode) -> bool {
    device.name() != Some(VIRTUAL_NAME) && device.supported_keys().is_some_and(|k| k.contains(key))
}

/// Merges the presses of all devices, so a remapper's copy of a key counts once.
#[derive(Default)]
struct Edges {
    down: bool,
}

impl Edges {
    fn press(&mut self) -> Option<KeyEdge> {
        (!std::mem::replace(&mut self.down, true)).then_some(KeyEdge::TriggerDown)
    }

    /// `still_held`: a real keyboard still has the key down, so the release was only a copy.
    fn release(&mut self, still_held: bool) -> Option<KeyEdge> {
        if still_held {
            return None;
        }
        std::mem::replace(&mut self.down, false).then_some(KeyEdge::TriggerUp)
    }
}

struct State {
    edges: Edges,
    real: Keyboards,
    polling: bool,
}

impl State {
    fn still_held(&mut self, key: KeyCode) -> bool {
        self.real.refresh();
        self.real.iter_mut().any(|k| !k.remapped && k.holds(key))
    }
}

#[derive(Clone)]
struct Watch {
    key: KeyCode,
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
                Ok(device) if has_key(&device, self.key) => {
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
        // Ends when the device goes away.
        while let Ok(events) = device.fetch_events() {
            for event in events {
                let EventSummary::Key(_, key, value) = event.destructure() else {
                    continue;
                };
                match value {
                    1 if key == self.key => self.send(lock(&self.state).edges.press()),
                    0 if key == self.key => self.release(),
                    1 if key == KeyCode::KEY_ESC => self.send(Some(KeyEdge::Escape)),
                    // Codes from 0x100 up to 0x160 are mouse and gamepad buttons.
                    1 if !(0x100..0x160).contains(&key.code()) => {
                        self.send(Some(KeyEdge::OtherDown));
                    }
                    _ => {}
                }
            }
        }
        lock(&self.seen).remove(&path);
        drop(device);
        self.release();
    }

    fn release(&self) {
        let mut state = lock(&self.state);
        let held = state.still_held(self.key);
        self.send(state.edges.release(held));
        if held && !std::mem::replace(&mut state.polling, true) {
            drop(state);
            // A grabbing remapper sends nothing more once its copy is up, so ask the keyboard.
            let watch = self.clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_millis(15));
                    let mut state = lock(&watch.state);
                    let held = state.still_held(watch.key);
                    if !held || !state.edges.down {
                        watch.send(state.edges.release(held));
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
pub fn watch_keys(trigger: Trigger, keys: UnboundedSender<KeyEdge>) -> Result<()> {
    let key = key_code(trigger);
    let watch = Watch {
        key,
        keys,
        state: Arc::new(Mutex::new(State {
            edges: Edges::default(),
            real: Keyboards::new(key),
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
        tracing::warn!("no keyboard has the key {trigger} yet; waiting for one");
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
        let mut edges = Edges::default();
        assert_eq!(edges.press(), Some(KeyEdge::TriggerDown));
        assert_eq!(edges.press(), None);
        assert_eq!(edges.release(true), None);
        assert_eq!(edges.release(false), Some(KeyEdge::TriggerUp));
        assert_eq!(edges.release(false), None);
    }

    #[test]
    fn function_keys_have_the_kernel_codes() {
        assert_eq!(key_code(Trigger::F(1)), KeyCode::KEY_F1);
        assert_eq!(key_code(Trigger::F(10)), KeyCode::KEY_F10);
        assert_eq!(key_code(Trigger::F(11)), KeyCode::KEY_F11);
        assert_eq!(key_code(Trigger::F(13)), KeyCode::KEY_F13);
        assert_eq!(key_code(Trigger::F(24)), KeyCode::KEY_F24);
    }
}
