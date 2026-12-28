//! Speech engines. Each one takes audio while it is recorded and reports text as it understands it.

pub mod elevenlabs;
#[cfg(feature = "local")]
pub mod local;
pub mod models;
pub mod openai;
pub mod soniox;
pub(crate) mod wire;

use anyhow::Result;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::config::{COMMAND, Config, EngineKind};

/// All engines receive 16 kHz mono samples. The sender is dropped when the recording ends.
pub const SAMPLE_RATE: u32 = 16_000;
/// Upper bound on text accepted from an engine in one dictation (1 MiB).
pub(super) const MAX_TEXT: usize = 1024 * 1024;
/// Upper bound on cumulative streamed update bytes accepted in one dictation (16 MiB).
pub(super) const MAX_STREAM_BYTES: usize = 16 * MAX_TEXT;
/// Upper bound on WebSocket messages accepted from an engine in one dictation. Services send a few
/// a second, so this leaves room for hours of hands-free dictation.
pub(super) const MAX_MESSAGES: usize = 200_000;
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
pub async fn verify(engine: EngineKind, config: &Config) -> Result<String> {
    match engine {
        EngineKind::ElevenLabs => elevenlabs::verify(config).await,
        EngineKind::Soniox => soniox::verify(config).await,
        EngineKind::OpenAi => openai::verify(config).await,
        EngineKind::Local if cfg!(not(feature = "local")) => {
            anyhow::bail!("this build has no offline engine")
        }
        EngineKind::Local => {
            let model = models::choose(config)?;
            models::language(model, config)?;
            if !models::is_installed(model) {
                anyhow::bail!(
                    "model {0} is not installed. Run: {COMMAND} models download {0}",
                    model.name
                );
            }
            Ok(format!("model {} is installed", model.name))
        }
    }
}

/// `next` as it has to be appended to `so_far`: with a space, except after Chinese or Japanese.
fn joined(so_far: &str, next: &str) -> String {
    let next = next.trim();
    match so_far.chars().last() {
        Some(last) if !next.is_empty() && !last.is_whitespace() && !is_unspaced(last) => {
            format!(" {next}")
        }
        _ => next.to_string(),
    }
}

pub(crate) fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{9fff}' | '\u{ff00}'..='\u{ffef}')
}
