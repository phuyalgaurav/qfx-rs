use anyhow::{Context, Result};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Alert,
    Checkout,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub campaign: String,
    pub movie: String,
    pub movie_id: u32,
    pub city: String,
    pub city_id: u32,
    pub cinema: String,
    pub seat: String,
    pub start: String,
    pub end: String,
    pub dates: Vec<String>,
    pub interval_secs: u64,
    pub timeout_secs: u64,
    pub max_attempts: u8,
    pub retry_after_secs: u64,
    pub retry_window_secs: u64,
    pub warnings: Vec<u32>,
    pub mode: Mode,
    pub accept_terms: bool,
    pub desktop: bool,
    pub headless: bool,
    pub chrome: Option<PathBuf>,
    pub webhook_file: Option<PathBuf>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).context("failed to read config file")?;
        let cfg: Self = toml::from_str(&raw)
            .map_err(|err| anyhow::anyhow!("invalid TOML: {}", err.message()))?;
        Ok(cfg)
    }
}
