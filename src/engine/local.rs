use anyhow::Result;
use tokio::sync::mpsc::UnboundedSender;

use super::{Audio, Update};
use crate::config::Config;

pub async fn transcribe(
    _config: &Config,
    _audio: Audio,
    _updates: UnboundedSender<Update>,
) -> Result<String> {
    anyhow::bail!("not implemented")
}

/// Loads the model ahead of the first dictation.
pub fn warm_up(_config: &Config) -> Result<()> {
    Ok(())
}
