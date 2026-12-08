mod config;

use anyhow::Result;
use config::Config;
use std::path::Path;

fn main() -> Result<()> {
    let cfg = Config::load(Path::new("config.toml"))?;
    println!("loaded campaign: {}", cfg.campaign);
    Ok(())
}
