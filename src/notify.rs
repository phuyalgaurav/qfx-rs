use crate::config::Config;
use anyhow::Result;
use std::process::Command;

pub fn send(cfg: &Config, summary: &str, _link: Option<&str>) -> Result<()> {
    println!("{summary}");

    if cfg.desktop && cfg!(target_os = "macos") {
        let _ = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 1 of argv) with title \"QFX\" sound name \"Glass\"",
                "-e",
                "end run",
                summary,
            ])
            .output();
    }

    Ok(())
}
