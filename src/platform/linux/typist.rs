use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use arboard::{
    ClearExtLinux, Clipboard, GetExtLinux, ImageData, LinuxClipboardKind as Selection, SetExtLinux,
};
use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, EventType, InputEvent, KeyCode};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
use x11rb::rust_connection::RustConnection;

use super::keys::{Keyboards, VIRTUAL_NAME, key_code};
use crate::config::{COMMAND, Config};

/// Held, these turn Shift+Insert into something else.
const BLOCKING: [KeyCode; 6] = [
    KeyCode::KEY_LEFTCTRL,
    KeyCode::KEY_RIGHTCTRL,
    KeyCode::KEY_LEFTALT,
    KeyCode::KEY_RIGHTALT,
    KeyCode::KEY_LEFTMETA,
    KeyCode::KEY_RIGHTMETA,
];
/// Time for the clipboard to be announced before the paste key.
const SETTLE: Duration = Duration::from_millis(50);
/// An app reads the clipboard after the key press, so the next text must not come too soon.
const BETWEEN_PASTES: Duration = Duration::from_millis(150);
/// Slow apps read late; only then is the user's clipboard put back.
const RESTORE_AFTER: Duration = Duration::from_millis(800);
/// Terminals paste the primary selection with Shift+Insert, most other apps the clipboard.
const SELECTIONS: [Selection; 2] = [Selection::Clipboard, Selection::Primary];

enum Saved {
    Text(String),
    Image(ImageData<'static>),
    /// Nothing, or something that cannot be read back.
    Other,
}

/// Types into whatever has the focus. Used from one thread.
pub struct Typist {
    clipboard: Clipboard,
    keyboard: VirtualDevice,
    held: Keyboards,
    trigger: KeyCode,
    /// The remapper's copy of the trigger was released while the user still holds the key.
    lifted: bool,
    saved: Option<[Saved; 2]>,
    pasted: String,
    pasted_at: Option<Instant>,
    x11: Option<(RustConnection, u32, u32)>,
}

pub(super) fn virtual_keyboard(name: &str) -> std::io::Result<VirtualDevice> {
    // Only these two keys, so remappers do not take it for a keyboard to grab.
    let mut keys = AttributeSet::<KeyCode>::new();
    keys.insert(KeyCode::KEY_LEFTSHIFT);
    keys.insert(KeyCode::KEY_INSERT);
    VirtualDevice::builder()?
        .name(name)
        .with_keys(&keys)?
        .build()
}

fn press(device: &mut VirtualDevice) -> std::io::Result<()> {
    let key = |code: KeyCode, value| InputEvent::new(EventType::KEY.0, code.code(), value);
    device.emit(&[key(KeyCode::KEY_LEFTSHIFT, 1), key(KeyCode::KEY_INSERT, 1)])?;
    std::thread::sleep(Duration::from_millis(15));
    device.emit(&[key(KeyCode::KEY_INSERT, 0), key(KeyCode::KEY_LEFTSHIFT, 0)])
}

fn active_window_source() -> Option<(RustConnection, u32, u32)> {
    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let atom = conn
        .intern_atom(false, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    Some((conn, root, atom))
}

impl Typist {
    pub fn new(config: &Config) -> Result<Self> {
        let keyboard = virtual_keyboard(VIRTUAL_NAME).with_context(|| {
            format!("cannot create the virtual keyboard. Run `{COMMAND} doctor` for the fix")
        })?;
        let clipboard = Clipboard::new().context(
            "cannot reach the clipboard; start this from your desktop session (DISPLAY is needed)",
        )?;
        let trigger = key_code(config.hotkey);
        Ok(Self {
            clipboard,
            keyboard,
            // Every keyboard has Shift, and so do the copies remappers make.
            held: Keyboards::new(KeyCode::KEY_LEFTSHIFT),
            trigger,
            lifted: false,
            saved: None,
            pasted: String::new(),
            pasted_at: None,
            x11: active_window_source(),
        })
    }

    /// Identifies the focused app, so typing can stop when the user moves to another one.
    pub fn focused_app(&self) -> Option<String> {
        // Wayland windows are not visible here: the property is then empty, giving None.
        let (conn, root, active) = self.x11.as_ref()?;
        let window = conn
            .get_property(false, *root, *active, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?
            .value32()?
            .next()
            .filter(|&w| w != 0)?;
        let class = conn
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
            .ok()?
            .reply()
            .ok()?
            .value;
        (!class.is_empty()).then(|| String::from_utf8_lossy(&class).into_owned())
    }

    /// False while a key the user holds would turn the text into shortcuts.
    pub fn ready(&mut self) -> bool {
        self.held.refresh();
        let trigger = self.trigger;
        if BLOCKING.contains(&trigger) {
            let real = self
                .held
                .iter_mut()
                .any(|k| !k.remapped && k.holds(trigger));
            let mut copy = false;
            for k in self
                .held
                .iter_mut()
                .filter(|k| k.remapped && k.holds(trigger))
            {
                copy = true;
                // The desktop only sees the remapper's copy: release that, the finger stays.
                if real {
                    let up = InputEvent::new(EventType::KEY.0, trigger.code(), 0);
                    let syn = InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0);
                    match k.device.send_events(&[up, syn]) {
                        Ok(()) => self.lifted = true,
                        Err(e) => tracing::debug!("cannot release the key copy: {e}"),
                    }
                }
            }
            if !real && !copy {
                self.lifted = false;
            }
        }
        let lifted = self.lifted;
        !self.held.iter_mut().any(|k| {
            BLOCKING
                .iter()
                .any(|&m| !(lifted && !k.remapped && m == trigger) && k.holds(m))
        })
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        if let Some(at) = self.pasted_at {
            std::thread::sleep(BETWEEN_PASTES.saturating_sub(at.elapsed()));
        }
        if self.saved.is_none() {
            self.saved = Some(SELECTIONS.map(|s| self.save(s)));
        }
        self.set(Selection::Clipboard, text)
            .context("cannot write the clipboard")?;
        // Some compositors have no primary selection; their terminals use the clipboard.
        if let Err(e) = self.set(Selection::Primary, text) {
            tracing::debug!("no primary selection: {e}");
        }
        text.clone_into(&mut self.pasted);
        std::thread::sleep(SETTLE);
        press(&mut self.keyboard).context("cannot press the paste key")?;
        self.pasted_at = Some(Instant::now());
        Ok(())
    }

    /// Called once after the last text of a dictation: puts back anything that was borrowed.
    pub fn finish(&mut self) {
        let Some(saved) = self.saved.take() else {
            return;
        };
        if let Some(at) = self.pasted_at.take() {
            std::thread::sleep(RESTORE_AFTER.saturating_sub(at.elapsed()));
        }
        for (selection, old) in SELECTIONS.into_iter().zip(saved) {
            // Something the user copied in the meantime stays.
            let current = self.clipboard.get().clipboard(selection).text();
            if current.ok().as_deref() != Some(self.pasted.as_str()) {
                continue;
            }
            let restored = match old {
                Saved::Text(t) => self.set(selection, &t),
                Saved::Image(i) => self.clipboard.set().clipboard(selection).image(i),
                Saved::Other => self.clipboard.clear_with().clipboard(selection),
            };
            if let Err(e) = restored {
                tracing::warn!("cannot restore the clipboard: {e}");
            }
        }
    }

    /// Leaves text on the clipboard when it could not be typed.
    pub fn copy(&mut self, text: &str) -> Result<()> {
        self.saved = None;
        self.set(Selection::Clipboard, text)
            .context("cannot write the clipboard")
    }

    fn set(&mut self, selection: Selection, text: &str) -> Result<(), arboard::Error> {
        self.clipboard.set().clipboard(selection).text(text)
    }

    fn save(&mut self, selection: Selection) -> Saved {
        if let Ok(text) = self.clipboard.get().clipboard(selection).text() {
            return Saved::Text(text);
        }
        match self.clipboard.get().clipboard(selection).image() {
            Ok(image) => Saved::Image(image),
            Err(_) => Saved::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs /dev/uinput. The device is grabbed first, so the desktop never sees the keys.
    #[test]
    #[ignore = "needs access to /dev/uinput"]
    fn the_paste_key_is_shift_insert() {
        let mut keyboard = virtual_keyboard("dictate-anything test keyboard").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let node = keyboard
            .enumerate_dev_nodes_blocking()
            .unwrap()
            .flatten()
            .next()
            .unwrap();
        let mut reader = evdev::Device::open(node).unwrap();
        reader.grab().unwrap();
        press(&mut keyboard).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let got: Vec<_> = reader
            .fetch_events()
            .unwrap()
            .filter(|e| e.event_type() == EventType::KEY)
            .map(|e| (KeyCode::new(e.code()), e.value()))
            .collect();
        assert_eq!(
            got,
            [
                (KeyCode::KEY_LEFTSHIFT, 1),
                (KeyCode::KEY_INSERT, 1),
                (KeyCode::KEY_INSERT, 0),
                (KeyCode::KEY_LEFTSHIFT, 0),
            ]
        );
    }
}
