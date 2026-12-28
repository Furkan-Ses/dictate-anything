use anyhow::Result;
use tokio::sync::mpsc::UnboundedSender;

use super::{Check, KeyEdge};
use crate::config::{Config, Trigger};

/// Reports the push-to-talk key from a background thread, whichever app is focused.
/// Returns once the key is being watched, or the reason why it cannot be.
pub fn watch_keys(_trigger: Trigger, _keys: UnboundedSender<KeyEdge>) -> Result<()> {
    anyhow::bail!("not implemented")
}

/// Types into whatever has the focus. Used from one thread.
pub struct Typist;

impl Typist {
    pub fn new(_config: &Config) -> Result<Self> {
        anyhow::bail!("not implemented")
    }

    /// Identifies the focused app, so typing can stop when the user moves to another one.
    pub fn focused_app(&self) -> Option<String> {
        None
    }

    /// False while a key the user holds would turn the text into shortcuts.
    pub fn ready(&mut self) -> bool {
        true
    }

    pub fn type_text(&mut self, _text: &str) -> Result<()> {
        anyhow::bail!("not implemented")
    }

    /// Called once after the last text of a dictation: puts back anything that was borrowed.
    pub fn finish(&mut self) {}

    /// Leaves text on the clipboard when it could not be typed.
    pub fn copy(&mut self, _text: &str) -> Result<()> {
        anyhow::bail!("not implemented")
    }
}

/// What must be allowed or installed on this system.
pub fn checks(_config: &Config) -> Vec<Check> {
    Vec::new()
}

/// True when the user asked the system for fewer animations.
pub fn reduced_motion() -> bool {
    false
}

/// Shows a desktop notification. Best effort.
pub fn notify(_title: &str, _body: &str) {}

/// Starts the program at login and now. Running it again updates the installation.
pub fn install_service() -> Result<()> {
    anyhow::bail!("not implemented")
}

/// Stops the program and removes what `install_service` created.
pub fn uninstall_service() -> Result<()> {
    anyhow::bail!("not implemented")
}
