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
