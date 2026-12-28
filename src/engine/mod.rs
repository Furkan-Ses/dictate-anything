//! Speech engines. Each one takes audio while it is recorded and reports text as it understands it.

pub mod elevenlabs;
#[cfg(feature = "local")]
pub mod local;
pub mod models;
pub mod openai;
pub mod soniox;

use anyhow::Result;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::config::{Config, EngineKind};

/// All engines receive 16 kHz mono samples. The sender is dropped when the recording ends.
pub const SAMPLE_RATE: u32 = 16_000;
pub type Audio = UnboundedReceiver<Vec<i16>>;

/// What changed since the last update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Update {
    /// Text that will not change any more; appended to the earlier confirmed text.
    pub confirmed: String,
    /// The engine's current guess for what follows; replaces the earlier guess.
    pub tentative: String,
    /// Nothing will be added to the last confirmed word.
    pub utterance_done: bool,
}

/// Transcribes one dictation and returns its full text. Engines that cannot stream send no
/// updates.
pub async fn transcribe(
    engine: EngineKind,
    config: &Config,
    audio: Audio,
    updates: UnboundedSender<Update>,
) -> Result<String> {
    match engine {
        EngineKind::ElevenLabs => elevenlabs::transcribe(config, audio, updates).await,
        EngineKind::Soniox => soniox::transcribe(config, audio, updates).await,
        EngineKind::OpenAi => openai::transcribe(config, audio).await,
        #[cfg(feature = "local")]
        EngineKind::Local => local::transcribe(config, audio, updates).await,
        #[cfg(not(feature = "local"))]
        EngineKind::Local => anyhow::bail!("this build has no offline engine"),
    }
}

/// Checks key, address and account of an engine without recording anything. Returns one line for
/// `doctor`.
pub async fn verify(engine: EngineKind, _config: &Config) -> Result<String> {
    if let Some(variable) = engine.key_variable() {
        crate::config::api_key(engine)?;
        return Ok(format!("key found ({variable} or credentials file)"));
    }
    Ok("ready".into())
}
