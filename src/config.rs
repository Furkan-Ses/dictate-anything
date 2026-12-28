//! Settings (`config.toml`) and API keys (`credentials.toml`, readable only by the user).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::engine::wire::endpoint;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Names folders, the login service and the control socket.
pub const APP: &str = env!("CARGO_PKG_NAME");
/// What the user types in a terminal.
pub const COMMAND: &str = "dictate";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
#[value(rename_all = "lowercase")]
pub enum EngineKind {
    /// ElevenLabs Scribe, live text. Needs an API key.
    ElevenLabs,
    /// Soniox, live text. Needs an API key.
    Soniox,
    /// Any server with an OpenAI-compatible /audio/transcriptions endpoint.
    OpenAi,
    /// A model on this computer. No key, no network.
    Local,
}

impl EngineKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::ElevenLabs => "elevenlabs",
            Self::Soniox => "soniox",
            Self::OpenAi => "openai",
            Self::Local => "local",
        }
    }

    /// Environment variable that overrides the stored key.
    pub fn key_variable(self) -> Option<&'static str> {
        match self {
            Self::ElevenLabs => Some("ELEVENLABS_API_KEY"),
            Self::Soniox => Some("SONIOX_API_KEY"),
            Self::OpenAi => Some("OPENAI_API_KEY"),
            Self::Local => None,
        }
    }
}

pub const CLEANUP_KEY_VAR: &str = "CLEANUP_API_KEY";

/// Anything that can hold a stored API key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, clap::ValueEnum)]
#[value(rename_all = "lowercase")]
pub enum KeyTarget {
    ElevenLabs,
    Soniox,
    OpenAi,
    Local,
    Cleanup,
}

impl KeyTarget {
    pub fn name(self) -> &'static str {
        match self {
            Self::ElevenLabs => "elevenlabs",
            Self::Soniox => "soniox",
            Self::OpenAi => "openai",
            Self::Local => "local",
            Self::Cleanup => "cleanup",
        }
    }

    pub fn key_variable(self) -> Option<&'static str> {
        match self {
            Self::ElevenLabs => EngineKind::ElevenLabs.key_variable(),
            Self::Soniox => EngineKind::Soniox.key_variable(),
            Self::OpenAi => EngineKind::OpenAi.key_variable(),
            Self::Local => None,
            Self::Cleanup => Some(CLEANUP_KEY_VAR),
        }
    }
}

impl From<EngineKind> for KeyTarget {
    fn from(engine: EngineKind) -> Self {
        match engine {
            EngineKind::ElevenLabs => Self::ElevenLabs,
            EngineKind::Soniox => Self::Soniox,
            EngineKind::OpenAi => Self::OpenAi,
            EngineKind::Local => Self::Local,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub engine: EngineKind,
    /// Gets the whole recording when `engine` fails.
    pub fallback: Option<EngineKind>,
    /// Languages you speak, as two-letter codes. Empty means detect.
    pub languages: Vec<String>,
    /// Names and terms the engine should spell your way.
    pub vocabulary: Vec<String>,
    /// Key or key combination to hold while speaking; tap it twice for hands-free.
    pub hotkey: Hotkey,
    /// Type while you speak. Off: type everything at the end.
    pub live: bool,
    /// Leave out filler words.
    pub remove_fillers: bool,
    /// Microphone name as shown by `doctor`; unset means the system default.
    pub microphone: Option<String>,
    /// Heard text -> wanted text, applied during live typing and final output.
    pub replacements: BTreeMap<String, String>,
    pub cleanup: CleanupConfig,
    pub overlay: OverlayConfig,
    pub elevenlabs: ElevenLabsConfig,
    pub soniox: SonioxConfig,
    pub openai: OpenAiConfig,
    pub local: LocalConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            engine: EngineKind::Local,
            fallback: None,
            languages: Vec::new(),
            vocabulary: Vec::new(),
            hotkey: Hotkey::default(),
            live: true,
            remove_fillers: true,
            microphone: None,
            replacements: BTreeMap::new(),
            cleanup: CleanupConfig::default(),
            overlay: OverlayConfig::default(),
            elevenlabs: ElevenLabsConfig::default(),
            soniox: SonioxConfig::default(),
            openai: OpenAiConfig::default(),
            local: LocalConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CleanupConfig {
    /// Second key or combination that sends the transcript through a chat model before typing.
    pub hotkey: Option<Hotkey>,
    /// Base address of an OpenAI-compatible chat server, up to and including `/v1`.
    pub url: Option<String>,
    /// Model name on that server.
    pub model: Option<String>,
}

impl CleanupConfig {
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// True only when key, address and model are all configured.
    pub fn is_enabled(&self) -> bool {
        self.hotkey.is_some() && self.url().is_some() && self.model().is_some()
    }

    pub fn any_set(&self) -> bool {
        self.hotkey.is_some() || self.url().is_some() || self.model().is_some()
    }

    /// Settings that are still unset when clean-up is only partly configured.
    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.hotkey.is_none() {
            out.push("cleanup.hotkey");
        }
        if self.url().is_none() {
            out.push("cleanup.url");
        }
        if self.model().is_none() {
            out.push("cleanup.model");
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverlayConfig {
    pub enabled: bool,
    /// Size factor on top of the screen's own scaling.
    pub scale: f32,
    /// Fewer and calmer movements. Unset follows the system setting.
    pub reduced_motion: Option<bool>,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            scale: 1.0,
            reduced_motion: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ElevenLabsConfig {
    pub model: String,
}

impl Default for ElevenLabsConfig {
    fn default() -> Self {
        Self {
            model: "scribe_v3_live".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SonioxConfig {
    pub model: String,
}

impl Default for SonioxConfig {
    fn default() -> Self {
        Self {
            model: "stt-rt-v6".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenAiConfig {
    /// Base address, up to and including `/v1`.
    pub url: String,
    pub model: String,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            url: "https://api.groq.com/openai/v1".into(),
            model: "whisper-large-v3-turbo".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalConfig {
    /// A name from `models list`, or `auto` to choose by `languages`.
    pub model: String,
    /// 0 chooses by the number of processor cores.
    pub threads: usize,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            model: "auto".into(),
            threads: 0,
        }
    }
}

/// One physical key. Letters and digits are those of the main block, not the number pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
    LeftShift,
    RightShift,
    LeftSuper,
    RightSuper,
    CapsLock,
    ScrollLock,
    Pause,
    Menu,
    Insert,
    Space,
    Tab,
    Enter,
    Backspace,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    /// `b'a'` to `b'z'`.
    Letter(u8),
    /// 0 to 9.
    Digit(u8),
    /// F1 to F24.
    F(u8),
    /// Cancels, so it is never part of a hotkey.
    Escape,
    /// Any key without a name here.
    Other,
}

impl Key {
    pub fn is_modifier(self) -> bool {
        use Key::*;
        matches!(
            self,
            LeftCtrl
                | RightCtrl
                | LeftAlt
                | RightAlt
                | LeftShift
                | RightShift
                | LeftSuper
                | RightSuper
        )
    }

    /// Keys people need for writing and editing text.
    fn is_typing(self) -> bool {
        use Key::*;
        matches!(
            self,
            Space
                | Tab
                | Enter
                | Backspace
                | Delete
                | Home
                | End
                | PageUp
                | PageDown
                | Up
                | Down
                | Left
                | Right
                | Letter(_)
                | Digit(_)
        )
    }
}

/// The first name of a key is the one that is printed.
const KEY_NAMES: [(&str, Key); 30] = [
    ("left_ctrl", Key::LeftCtrl),
    ("right_ctrl", Key::RightCtrl),
    ("left_alt", Key::LeftAlt),
    ("right_alt", Key::RightAlt),
    ("left_shift", Key::LeftShift),
    ("right_shift", Key::RightShift),
    ("left_super", Key::LeftSuper),
    ("right_super", Key::RightSuper),
    ("caps_lock", Key::CapsLock),
    ("scroll_lock", Key::ScrollLock),
    ("pause", Key::Pause),
    ("menu", Key::Menu),
    ("insert", Key::Insert),
    ("space", Key::Space),
    ("tab", Key::Tab),
    ("enter", Key::Enter),
    ("backspace", Key::Backspace),
    ("delete", Key::Delete),
    ("home", Key::Home),
    ("end", Key::End),
    ("page_up", Key::PageUp),
    ("page_down", Key::PageDown),
    ("up", Key::Up),
    ("down", Key::Down),
    ("left", Key::Left),
    ("right", Key::Right),
    ("return", Key::Enter),
    ("capslock", Key::CapsLock),
    ("scrolllock", Key::ScrollLock),
    ("altgr", Key::RightAlt),
];

/// One part of a hotkey: a specific key, or a modifier on either side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Ctrl,
    Alt,
    Shift,
    Super,
    Key(Key),
}

impl Part {
    /// The physical keys that satisfy this part (a specific key is listed twice).
    pub fn keys(self) -> [Key; 2] {
        match self {
            Self::Ctrl => [Key::LeftCtrl, Key::RightCtrl],
            Self::Alt => [Key::LeftAlt, Key::RightAlt],
            Self::Shift => [Key::LeftShift, Key::RightShift],
            Self::Super => [Key::LeftSuper, Key::RightSuper],
            Self::Key(key) => [key, key],
        }
    }

    fn parse(name: &str) -> Option<Self> {
        let (side, base) = match name.split_once('_') {
            Some((side @ ("left" | "right"), base)) => (Some(side == "left"), base),
            _ => (None, name),
        };
        let modifier = match base {
            "ctrl" | "control" => Some(Self::Ctrl),
            "alt" | "option" | "opt" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            "super" | "cmd" | "command" | "win" | "windows" | "meta" => Some(Self::Super),
            _ => None,
        };
        if let Some(modifier) = modifier {
            return Some(match side {
                Some(left) => Self::Key(modifier.keys()[usize::from(!left)]),
                None => modifier,
            });
        }
        if let Some((_, key)) = KEY_NAMES.iter().find(|(n, _)| *n == name) {
            return Some(Self::Key(*key));
        }
        match name.as_bytes() {
            [c @ b'a'..=b'z'] => Some(Self::Key(Key::Letter(*c))),
            [c @ b'0'..=b'9'] => Some(Self::Key(Key::Digit(c - b'0'))),
            [b'f', ..] => name[1..]
                .parse()
                .ok()
                .filter(|n| (1..=24).contains(n))
                .map(|n| Self::Key(Key::F(n))),
            _ => None,
        }
    }
}

/// What the keyboards of this system call the two keys. All names are understood everywhere.
const ALT: &str = if cfg!(target_os = "macos") {
    "option"
} else {
    "alt"
};
const SUPER: &str = if cfg!(target_os = "macos") {
    "cmd"
} else if cfg!(windows) {
    "win"
} else {
    "super"
};

impl std::fmt::Display for Part {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Ctrl => f.write_str("ctrl"),
            Self::Alt => f.write_str(ALT),
            Self::Shift => f.write_str("shift"),
            Self::Super => f.write_str(SUPER),
            Self::Key(Key::Letter(c)) => write!(f, "{}", char::from(c)),
            Self::Key(Key::Digit(n)) => write!(f, "{n}"),
            Self::Key(Key::F(n)) => write!(f, "f{n}"),
            Self::Key(key) => {
                let name = KEY_NAMES.iter().find(|(_, k)| *k == key);
                let name = name.map_or("?", |(n, _)| n);
                f.write_str(&name.replace("alt", ALT).replace("super", SUPER))
            }
        }
    }
}

const PARTS: usize = 4;

/// What the user holds to talk: one to four parts, in any order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hotkey {
    /// Sorted, so that the order they were written in does not matter.
    parts: [Option<Part>; PARTS],
}

impl Hotkey {
    pub fn parts(self) -> impl Iterator<Item = Part> {
        self.parts.into_iter().flatten()
    }

    /// Every physical key that can be part of this hotkey.
    pub fn keys(self) -> impl Iterator<Item = Key> {
        self.parts().flat_map(|p| {
            let [a, b] = p.keys();
            std::iter::once(a).chain((a != b).then_some(b))
        })
    }

    /// True when a key that is not a modifier belongs to it.
    pub fn has_plain_key(self) -> bool {
        self.keys().any(|k| !k.is_modifier())
    }

    /// True when pressing `other` can satisfy every part of `self`.
    fn contained_in(self, other: Self) -> bool {
        let overlaps = |a: Part, b: Part| a.keys().iter().any(|k| b.keys().contains(k));
        self.parts().all(|p| other.parts().any(|o| overlaps(p, o)))
    }

    /// True when two hotkeys are the same or one contains the other.
    pub fn conflicts_with(self, other: Self) -> bool {
        self.contained_in(other) || other.contained_in(self)
    }

    /// Says why this system cannot use it, if it cannot.
    pub fn usable_here(self) -> Result<()> {
        if cfg!(target_os = "macos")
            && let Some(key) = self.keys().find(|k| {
                matches!(
                    k,
                    Key::CapsLock | Key::ScrollLock | Key::Pause | Key::F(21..)
                )
            })
        {
            bail!(
                "macOS cannot use {} in a hotkey. Choose another, for example: right_option",
                Part::Key(key)
            );
        }
        Ok(())
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        // MacBooks have no right Control key.
        let key = if cfg!(target_os = "macos") {
            Key::RightAlt
        } else {
            Key::RightCtrl
        };
        Self {
            parts: [Some(Part::Key(key)), None, None, None],
        }
    }
}

impl FromStr for Hotkey {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        const EXAMPLE: &str = "for example: right_ctrl, f9 or ctrl+alt+space";
        let mut parts: Vec<Part> = Vec::new();
        for word in s.split('+') {
            let name = word.trim().to_lowercase().replace(['-', ' '], "_");
            if name == "esc" || name == "escape" {
                bail!("Esc cancels a dictation, so it cannot be in the hotkey; {EXAMPLE}");
            }
            let part = Part::parse(&name)
                .with_context(|| format!("unknown key '{}' in '{s}'; {EXAMPLE}", word.trim()))?;
            // `ctrl+right_ctrl` asks for the same key twice too.
            let overlaps = |a: Part, b: Part| a.keys().iter().any(|k| b.keys().contains(k));
            let either = |p: Part| !matches!(p, Part::Key(_));
            if parts
                .iter()
                .any(|&p| p == part || ((either(p) || either(part)) && overlaps(p, part)))
            {
                bail!("'{s}' names a key twice; {EXAMPLE}");
            }
            parts.push(part);
        }
        if parts.len() > PARTS {
            bail!("'{s}' has more than {PARTS} keys; {EXAMPLE}");
        }
        let guarded = parts.iter().any(|p| {
            p.keys()[0].is_modifier() && !matches!(p.keys()[0], Key::LeftShift | Key::RightShift)
        });
        if !guarded && parts.iter().any(|p| p.keys()[0].is_typing()) {
            bail!(
                "'{s}' would get in the way of normal typing; add ctrl, alt or super, \
                 for example: ctrl+alt+space"
            );
        }
        parts.sort();
        let mut sorted = [None; PARTS];
        for (slot, part) in sorted.iter_mut().zip(parts) {
            *slot = Some(part);
        }
        Ok(Self { parts: sorted })
    }
}

impl TryFrom<String> for Hotkey {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Hotkey> for String {
    fn from(h: Hotkey) -> Self {
        h.to_string()
    }
}

impl std::fmt::Display for Hotkey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, part) in self.parts().enumerate() {
            if i > 0 {
                f.write_str("+")?;
            }
            write!(f, "{part}")?;
        }
        Ok(())
    }
}

/// `~/.config/<app>`, `~/Library/Application Support/<app>` or `%APPDATA%\<app>`.
pub fn config_dir() -> PathBuf {
    base_dir("CONFIG_DIR", dirs::config_dir())
}

/// Downloaded models and the last failed recording.
pub fn data_dir() -> PathBuf {
    base_dir("DATA_DIR", dirs::data_local_dir())
}

fn base_dir(variable: &str, system: Option<PathBuf>) -> PathBuf {
    match std::env::var_os(format!(
        "{}_{variable}",
        APP.to_uppercase().replace('-', "_")
    )) {
        Some(dir) if !dir.is_empty() => dir.into(),
        _ => system.unwrap_or_else(|| ".".into()).join(APP),
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

fn credentials_path() -> PathBuf {
    config_dir().join("credentials.toml")
}

impl Config {
    /// Reads the settings; a missing file means defaults.
    pub fn load() -> Result<Self> {
        let path = config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        self.save_at(config_path())
    }

    /// A link to a file kept elsewhere, such as in a dotfiles folder, stays a link. The file with
    /// the API keys is not treated this way: a link there is replaced.
    fn save_at(&self, path: PathBuf) -> Result<()> {
        let path = if path.is_symlink() {
            std::fs::canonicalize(&path).unwrap_or(path)
        } else {
            path
        };
        write_private(&path, &toml::to_string_pretty(self)?)
    }

    /// Refuses combinations of settings that cannot work.
    pub fn validate(&self) -> Result<()> {
        let is_code =
            |l: &String| matches!(l.len(), 2 | 3) && l.bytes().all(|b| b.is_ascii_lowercase());
        if let Some(l) = self.languages.iter().find(|l| !is_code(l)) {
            bail!("'{l}' is not a language code. Examples: en, de, tr");
        }
        if !self.overlay.scale.is_finite() || self.overlay.scale <= 0.0 {
            bail!("overlay.scale must be a number above 0, for example 1.5");
        }
        for l in &self.languages {
            // Only codes that are no language at all: "se" and "kr", for example, are languages.
            let meant = match l.as_str() {
                "at" => "de",
                "cn" => "zh",
                "cz" => "cs",
                "dk" => "da",
                "gb" | "us" => "en",
                "gr" => "el",
                "jp" => "ja",
                "ua" => "uk",
                "vn" => "vi",
                _ => continue,
            };
            bail!("'{l}' is a country, not a language. Did you mean {meant}?");
        }
        endpoint("openai", "openai.url", &self.openai.url, "")?;
        if let Some(url) = self.cleanup.url() {
            endpoint("cleanup", "cleanup.url", url, "")?;
        }
        self.validate_hotkeys()
    }

    /// Refuses a clean-up hotkey that is the same as or overlaps the main hotkey.
    pub fn validate_hotkeys(&self) -> Result<()> {
        if let Some(cleanup) = self.cleanup.hotkey
            && self.hotkey.conflicts_with(cleanup)
        {
            bail!(
                "hotkey ({}) and cleanup.hotkey ({cleanup}) cannot be the same or contain each \
                 other. Choose a different key with `{COMMAND} hotkey <keys>` or \
                 `{COMMAND} config set cleanup.hotkey <keys>`",
                self.hotkey
            );
        }
        Ok(())
    }

    /// Sets one value by its dotted name, for example `overlay.scale` to `1.5`.
    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        let (parent, leaf) = name.rsplit_once('.').unwrap_or(("", name));
        let list = value.split(',').map(str::trim).filter(|s| !s.is_empty());
        let forms = [
            // An optional setting is cleared by leaving it out.
            (value.is_empty() || value == "none").then_some(None),
            toml::from_str::<toml::Table>(&format!("v = {value}"))
                .ok()
                .and_then(|mut t| t.remove("v"))
                .map(Some),
            Some(Some(toml::Value::from(value))),
            Some(Some(toml::Value::Array(list.map(Into::into).collect()))),
        ];

        // Only the settings type knows which form is right, so each one is tried against it.
        let mut reason = None;
        for form in forms.into_iter().flatten() {
            let mut root = toml::Table::try_from(&*self)?;
            let table = match parent {
                "" => Some(&mut root),
                _ => root.get_mut(parent).and_then(toml::Value::as_table_mut),
            };
            let table = table.with_context(|| format!("unknown setting '{name}'"))?;
            match form {
                Some(v) => table.insert(leaf.to_string(), v),
                None => table.remove(leaf),
            };
            match root.try_into::<Self>() {
                Ok(mut new) => {
                    for language in &mut new.languages {
                        language.make_ascii_lowercase();
                    }
                    new.validate()?;
                    if name == "local.model" {
                        crate::engine::models::choose(&new)?;
                    }
                    *self = new;
                    return Ok(());
                }
                Err(e) => reason.get_or_insert(e),
            };
        }
        bail!(
            "cannot set {name}: {}",
            reason.map_or_else(String::new, |e| e.message().to_string())
        )
    }
}

/// The API key for an engine: environment first, then the credentials file.
pub fn api_key(engine: EngineKind) -> Result<String> {
    api_key_for(engine.into())
}

/// The API key for a target (`elevenlabs`, `soniox`, `openai`, `cleanup`).
pub fn api_key_for(target: KeyTarget) -> Result<String> {
    optional_key(target)?.with_context(|| {
        format!(
            "no API key for {0}. Run: {COMMAND} key set {0}",
            target.name()
        )
    })
}

/// Reads an optional API key (environment first, then `credentials.toml`).
pub fn optional_key(target: KeyTarget) -> Result<Option<String>> {
    let Some(variable) = target.key_variable() else {
        bail!("{} needs no API key", target.name());
    };
    if let Ok(key) = std::env::var(variable)
        && !key.trim().is_empty()
    {
        return Ok(Some(key.trim().to_string()));
    }
    Ok(read_credentials()?.remove(target.name()))
}

pub fn store_api_key(engine: EngineKind, key: &str) -> Result<()> {
    store_key(engine.into(), key)
}

pub fn check_key(key: &str) -> Result<&str> {
    let key = key.trim();
    if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("that does not look like an API key");
    }
    Ok(key)
}

pub fn store_key(target: KeyTarget, key: &str) -> Result<()> {
    let key = check_key(key)?;
    if target.key_variable().is_none() {
        bail!("{} needs no API key", target.name());
    }
    let mut all = read_credentials()?;
    all.insert(target.name().to_string(), key.to_string());
    write_private(&credentials_path(), &toml::to_string(&all)?)
}

pub fn remove_api_key(engine: EngineKind) -> Result<bool> {
    remove_key(engine.into())
}

pub fn remove_key(target: KeyTarget) -> Result<bool> {
    let mut all = read_credentials()?;
    let found = all.remove(target.name()).is_some();
    if found {
        write_private(&credentials_path(), &toml::to_string(&all)?)?;
    }
    Ok(found)
}

fn read_credentials() -> Result<BTreeMap<String, String>> {
    let path = credentials_path();
    match std::fs::read_to_string(&path) {
        // The parser's message would quote the line, and with it the key.
        Ok(text) => {
            toml::from_str(&text).map_err(|_| anyhow::anyhow!("{} is not valid", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Removes cloud API key variables from external helper commands that never need them.
pub fn clear_key_env(cmd: &mut std::process::Command) -> &mut std::process::Command {
    for target in [
        KeyTarget::ElevenLabs,
        KeyTarget::Soniox,
        KeyTarget::OpenAi,
        KeyTarget::Cleanup,
    ] {
        if let Some(var) = target.key_variable() {
            cmd.env_remove(var);
        }
    }
    cmd
}

/// Creates `dir` for the current user only. A folder that exists keeps its permissions: it may be
/// one the user chose, and the files in it are private by themselves.
pub(crate) fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(dir)
        .with_context(|| format!("cannot create {}", dir.display()))
}

/// Writes through a new temporary file, so a crash never leaves half a file behind and an
/// existing file or symlink at the temporary name cannot be followed.
pub(crate) fn write_private_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    let dir = path.parent().context("path without a folder")?;
    create_private_dir(dir)?;
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("private");
    let pid = std::process::id();
    let mut attempt = 0u32;
    let (tmp, mut file) = loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{stem}.tmp.{pid}.{seq}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 32 => {
                attempt += 1;
            }
            Err(e) => return Err(e).with_context(|| format!("cannot write {}", path.display())),
        }
    };
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.with_context(|| format!("cannot write {}", path.display()))
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    write_private_bytes(path, text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_settings_survive_a_round_trip() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), Config::default());
        assert!(
            toml::from_str::<Config>("engin = \"local\"").is_err(),
            "typos must be reported"
        );
    }

    #[test]
    fn a_country_is_not_taken_for_a_language() {
        let mut c = Config::default();
        let refused = c.set("languages", "en,jp").unwrap_err().to_string();
        assert!(refused.contains("Did you mean ja?"), "{refused}");
        // Irish: the offline models do not know it, but a cloud engine may.
        c.set("languages", "ga").unwrap();
        assert!(crate::engine::models::check_language(&c).is_err());
        c.engine = EngineKind::Soniox;
        assert!(crate::engine::models::check_language(&c).is_ok());
    }

    #[test]
    fn set_takes_plain_words_numbers_and_lists() {
        let mut c = Config::default();
        c.set("engine", "elevenlabs").unwrap();
        c.set("fallback", "local").unwrap();
        c.set("languages", "en, tr").unwrap();
        c.set("vocabulary", "Kubernetes").unwrap();
        c.set("overlay.scale", "1.5").unwrap();
        c.set("live", "false").unwrap();
        c.set("hotkey", "F9").unwrap();
        c.set("local.model", "whisper-base").unwrap();
        assert_eq!(c.engine, EngineKind::ElevenLabs);
        assert_eq!(c.fallback, Some(EngineKind::Local));
        assert_eq!(c.languages, ["en", "tr"]);
        c.set("languages", "EN,Tr").unwrap();
        assert_eq!(c.languages, ["en", "tr"]);
        assert!(c.set("local.model", "whisper-bass").is_err());
        assert_eq!(c.local.model, "whisper-base");
        assert!(c.set("languages", "turkish").is_err());
        assert!(c.set("languages", "en-US").is_err());
        assert!(c.set("overlay.scale", "nan").is_err());
        assert!(c.set("overlay.scale", "0").is_err());
        assert_eq!(c.vocabulary, ["Kubernetes"]);
        assert_eq!(c.overlay.scale, 1.5);
        assert!(!c.live);
        assert_eq!(c.hotkey.to_string(), "f9");
        c.set("fallback", "none").unwrap();
        assert_eq!(c.fallback, None);
        let before = c.clone();
        assert!(c.set("engine", "nope").is_err());
        assert!(c.set("overlay.nope", "1").is_err());
        assert!(c.set("a.b", "1").is_err());
        assert_eq!(c, before);
    }

    fn hotkey(s: &str) -> String {
        s.parse::<Hotkey>().unwrap().to_string()
    }

    #[test]
    fn hotkeys_have_one_canonical_form_that_parses_back() {
        for (written, canonical) in [
            ("Right Option", "right_alt"),
            ("right_cmd", "right_super"),
            ("right_win", "right_super"),
            ("left_option", "left_alt"),
            ("F9", "f9"),
            ("super+ctrl", "ctrl+super"),
            ("ctrl+win", "ctrl+super"),
            ("Space + Option + Control", "ctrl+alt+space"),
            ("cmd+shift+d", "shift+super+d"),
            ("right-ctrl+7", "right_ctrl+7"),
            ("left_ctrl+right_ctrl", "left_ctrl+right_ctrl"),
            ("pause", "pause"),
        ] {
            let canonical = canonical.replace("alt", ALT).replace("super", SUPER);
            assert_eq!(hotkey(written), canonical, "{written}");
            assert_eq!(hotkey(&canonical), canonical);
        }
    }

    #[test]
    fn hotkeys_that_cannot_work_are_refused_with_a_reason() {
        for (written, reason) in [
            ("", "unknown key"),
            ("f25", "unknown key"),
            ("hyper+a", "unknown key"),
            ("ctrl+", "unknown key"),
            ("ctrl+ctrl", "twice"),
            ("ctrl+right_ctrl", "twice"),
            ("a+a+ctrl", "twice"),
            ("ctrl+alt+shift+super+d", "more than 4"),
            ("a", "normal typing"),
            ("7", "normal typing"),
            ("space", "normal typing"),
            ("shift+d", "normal typing"),
            ("right_shift+space", "normal typing"),
            ("enter", "normal typing"),
            ("esc", "cancels"),
            ("ctrl+escape", "cancels"),
        ] {
            let error = written.parse::<Hotkey>().unwrap_err().to_string();
            assert!(error.contains(reason), "{written}: {error}");
            assert!(error.contains("for example"), "{written}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_private_sets_private_dir_and_file_modes() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("cfg");
        let file = dir.join("credentials.toml");
        write_private(&file, "elevenlabs = \"dummy\"\n").unwrap();
        assert_eq!(
            std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_settings_file_stays_linked_and_linked_keys_do_not() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("dotfiles.toml");
        let link = root.path().join("config.toml");
        std::fs::write(&real, "").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&real, &link).unwrap();
        Config::default().save_at(link.clone()).unwrap();
        assert!(link.is_symlink());
        assert!(!std::fs::read_to_string(&real).unwrap().is_empty());
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let elsewhere = root.path().join("elsewhere");
        let keys = root.path().join("credentials.toml");
        std::fs::write(&elsewhere, "").unwrap();
        symlink(&elsewhere, &keys).unwrap();
        write_private(&keys, "elevenlabs = \"dummy\"\n").unwrap();
        assert!(!keys.is_symlink());
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "");
    }

    #[cfg(unix)]
    #[test]
    fn clear_key_env_strips_api_keys_from_child_process() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args([
            "-c",
            "printf '%s|%s|%s|%s' \"$ELEVENLABS_API_KEY\" \"$SONIOX_API_KEY\" \
             \"$OPENAI_API_KEY\" \"$CLEANUP_API_KEY\"",
        ])
        .env("ELEVENLABS_API_KEY", "secret-1")
        .env("SONIOX_API_KEY", "secret-2")
        .env("OPENAI_API_KEY", "secret-3")
        .env("CLEANUP_API_KEY", "secret-4");
        clear_key_env(&mut cmd);
        let out = cmd.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "|||");
    }

    #[test]
    fn hotkey_conflict_detects_same_and_contained_hotkeys() {
        let conflicts = [
            ("right_ctrl", "right_ctrl"),
            ("right_ctrl", "ctrl"),
            ("right_ctrl", "right_ctrl+shift"),
            ("ctrl+super", "right_ctrl"),
            ("ctrl+alt", "right_ctrl+left_alt"),
            ("ctrl+alt", "right_ctrl+left_alt+space"),
            ("ctrl+space", "right_ctrl+space"),
            ("left_ctrl+right_ctrl", "ctrl"),
        ];
        for (a, b) in conflicts {
            let ha: Hotkey = a.parse().unwrap();
            let hb: Hotkey = b.parse().unwrap();
            assert!(ha.conflicts_with(hb), "{a} must conflict with {b}");
            assert!(hb.conflicts_with(ha), "{b} must conflict with {a}");
        }

        let allowed = [
            ("right_ctrl", "left_ctrl"),
            ("right_ctrl", "right_alt"),
            ("right_ctrl", "f9"),
            ("ctrl+alt", "ctrl+super"),
            ("ctrl+shift+a", "ctrl+shift+b"),
        ];
        for (a, b) in allowed {
            let ha: Hotkey = a.parse().unwrap();
            let hb: Hotkey = b.parse().unwrap();
            assert!(!ha.conflicts_with(hb), "{a} must not conflict with {b}");
            assert!(!hb.conflicts_with(ha), "{b} must not conflict with {a}");
        }

        let mut c = Config::default();
        c.set("hotkey", "ctrl+super").unwrap();
        assert!(c.set("cleanup.hotkey", "right_ctrl").is_err());
        assert_eq!(c.cleanup.hotkey, None);
        c.set("cleanup.hotkey", "f9").unwrap();
        assert_eq!(c.cleanup.hotkey.unwrap().to_string(), "f9");
        assert!(c.set("hotkey", "f9").is_err());
        assert_eq!(c.hotkey, "ctrl+super".parse().unwrap());
        c.set("cleanup.hotkey", "none").unwrap();
        assert_eq!(c.cleanup.hotkey, None);
    }
}
