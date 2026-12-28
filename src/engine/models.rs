//! The offline models that can be downloaded, and which one fits which language.

use anyhow::Result;

use crate::config::Config;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Model {
    pub name: &'static str,
    /// Two-letter codes.
    pub languages: &'static [&'static str],
    pub download_mb: u32,
    pub licence: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
}

pub const MODELS: &[Model] = &[];

/// The model the settings ask for; `auto` picks by language.
pub fn choose(_config: &Config) -> Result<&'static Model> {
    anyhow::bail!("not implemented")
}

pub fn is_installed(_model: &Model) -> bool {
    false
}

/// Downloads, checks and unpacks a model. `progress` receives bytes done and bytes in total.
pub async fn download(_model: &Model, _progress: impl FnMut(u64, u64)) -> Result<()> {
    anyhow::bail!("not implemented")
}

pub fn remove(_model: &Model) -> Result<()> {
    anyhow::bail!("not implemented")
}
