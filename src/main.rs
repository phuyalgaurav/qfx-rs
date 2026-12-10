mod browser;
mod config;
mod qfx;

use anyhow::Result;
use browser::Browser;
use clap::{Parser, ValueEnum};
use config::Config;
use std::path::PathBuf;

#[derive(ValueEnum, Clone, Copy, PartialEq)]
enum Action {
    /// Validate config without launching Chrome
    Validate,
    /// Read live availability without clicking seats or writing state
    Check,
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

fn check_qfx(cfg: &Config) -> Result<()> {
    let mut browser = Browser::start(cfg)?;
    if qfx::scan(&mut browser, cfg, None)?.is_none() {
        println!("No matching QFX seat");
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    let cfg = Config::load(&args.config)?;

    match args.action {
        Action::Validate => {
            println!("Config OK ({})", cfg.campaign);
        }
        Action::Check => {
            check_qfx(&cfg)?;
        }
    }

    Ok(())
}
