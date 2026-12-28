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
