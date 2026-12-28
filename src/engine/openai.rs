use anyhow::Result;

use super::Audio;
use crate::config::Config;

pub async fn transcribe(_config: &Config, _audio: Audio) -> Result<String> {
    anyhow::bail!("not implemented")
}
