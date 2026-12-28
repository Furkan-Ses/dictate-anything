//! Settings (`config.toml`) and API keys (`credentials.toml`, readable only by the user).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub engine: EngineKind,
    /// Used when `engine` fails before any text was typed.
    pub fallback: Option<EngineKind>,
    /// Languages you speak, as two-letter codes. Empty means detect.
    pub languages: Vec<String>,
    /// Names and terms the engine should spell your way.
    pub vocabulary: Vec<String>,
    /// Key to hold while speaking; tap it twice for hands-free.
    pub hotkey: Trigger,
    /// Type while you speak. Off: type everything at the end.
    pub live: bool,
    /// Leave out filler words where the engine can do that.
    pub remove_fillers: bool,
    /// Microphone name as shown by `doctor`; unset means the system default.
    pub microphone: Option<String>,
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
            hotkey: Trigger::default(),
            live: true,
            remove_fillers: true,
            microphone: None,
            overlay: OverlayConfig::default(),
            elevenlabs: ElevenLabsConfig::default(),
            soniox: SonioxConfig::default(),
            openai: OpenAiConfig::default(),
            local: LocalConfig::default(),
        }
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
            model: "scribe_v2_realtime".into(),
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

/// The push-to-talk key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Trigger {
    LeftCtrl,
    RightCtrl,
    LeftAlt,
    RightAlt,
    LeftSuper,
    RightSuper,
    CapsLock,
    ScrollLock,
    Pause,
    Menu,
    /// F1 to F24.
    F(u8),
}

impl Default for Trigger {
    fn default() -> Self {
        // MacBooks have no right Control key.
        if cfg!(target_os = "macos") {
            Self::RightAlt
        } else {
            Self::RightCtrl
        }
    }
}

const TRIGGER_NAMES: [(&str, Trigger); 15] = [
    ("left_ctrl", Trigger::LeftCtrl),
    ("right_ctrl", Trigger::RightCtrl),
    ("left_alt", Trigger::LeftAlt),
    ("right_alt", Trigger::RightAlt),
    ("left_super", Trigger::LeftSuper),
    ("right_super", Trigger::RightSuper),
    ("caps_lock", Trigger::CapsLock),
    ("scroll_lock", Trigger::ScrollLock),
    ("pause", Trigger::Pause),
    ("menu", Trigger::Menu),
    // Names people know from their own keyboard.
    ("left_option", Trigger::LeftAlt),
    ("right_option", Trigger::RightAlt),
    ("left_cmd", Trigger::LeftSuper),
    ("right_cmd", Trigger::RightSuper),
    ("right_win", Trigger::RightSuper),
];

impl FromStr for Trigger {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let name = s.trim().to_lowercase().replace(['-', ' '], "_");
        if let Some((_, t)) = TRIGGER_NAMES.iter().find(|(n, _)| *n == name) {
            return Ok(*t);
        }
        if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse().ok())
            && (1..=24).contains(&n)
        {
            return Ok(Self::F(n));
        }
        let names: Vec<_> = TRIGGER_NAMES.iter().take(10).map(|(n, _)| *n).collect();
        bail!(
            "unknown key '{s}'. Use f1 to f24 or one of: {}",
            names.join(", ")
        )
    }
}

impl TryFrom<String> for Trigger {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Trigger> for String {
    fn from(t: Trigger) -> Self {
        t.to_string()
    }
}

impl std::fmt::Display for Trigger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::F(n) => write!(f, "f{n}"),
            other => {
                let name = TRIGGER_NAMES.iter().find(|(_, t)| t == other);
                f.write_str(name.map_or("?", |(n, _)| n))
            }
        }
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
        write_private(&config_path(), &toml::to_string_pretty(self)?)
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
            match root.try_into() {
                Ok(new) => {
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
    let Some(variable) = engine.key_variable() else {
        bail!("{} needs no API key", engine.name());
    };
    if let Ok(key) = std::env::var(variable)
        && !key.trim().is_empty()
    {
        return Ok(key.trim().to_string());
    }
    read_credentials()?.remove(engine.name()).with_context(|| {
        format!(
            "no API key for {0}. Run: {COMMAND} key set {0}",
            engine.name()
        )
    })
}

pub fn store_api_key(engine: EngineKind, key: &str) -> Result<()> {
    let key = key.trim();
    if engine.key_variable().is_none() {
        bail!("{} needs no API key", engine.name());
    }
    if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("that does not look like an API key");
    }
    let mut all = read_credentials()?;
    all.insert(engine.name().to_string(), key.to_string());
    write_private(&credentials_path(), &toml::to_string(&all)?)
}

pub fn remove_api_key(engine: EngineKind) -> Result<bool> {
    let mut all = read_credentials()?;
    let found = all.remove(engine.name()).is_some();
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
        assert_eq!(c.vocabulary, ["Kubernetes"]);
        assert_eq!(c.overlay.scale, 1.5);
        assert!(!c.live);
        assert_eq!(c.hotkey, Trigger::F(9));
        c.set("fallback", "none").unwrap();
        assert_eq!(c.fallback, None);
        let before = c.clone();
        assert!(c.set("engine", "nope").is_err());
        assert!(c.set("overlay.nope", "1").is_err());
        assert!(c.set("a.b", "1").is_err());
        assert_eq!(c, before);
    }

    #[test]
    fn trigger_names() {
        assert_eq!(
            "Right Option".parse::<Trigger>().unwrap(),
            Trigger::RightAlt
        );
        assert_eq!(Trigger::RightAlt.to_string(), "right_alt");
        assert!("f25".parse::<Trigger>().is_err());
        assert!("space".parse::<Trigger>().is_err());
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
}
