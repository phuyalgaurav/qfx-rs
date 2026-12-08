mod config;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use config::Config;
use std::path::PathBuf;

#[derive(ValueEnum, Clone, Copy, PartialEq)]
enum Action {
    /// Validate config without launching Chrome
    Validate,
}

#[derive(Parser)]
#[command(version, about = "Watch a specific seat at a Nepal cinema")]
struct Args {
    #[arg(value_enum)]
    action: Action,

    #[arg(short, long, default_value = "config.toml")]
    config: PathBuf,

    #[arg(long, default_value = ".state")]
    state: PathBuf,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let cfg = Config::load(&args.config)?;

    match args.action {
        Action::Validate => {
            println!("Config OK ({})", cfg.campaign);
        }
    }

    Ok(())
}
