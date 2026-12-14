use crate::config::Config;
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::fs;
use std::process::Command;
use std::time::Duration;

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .max_redirects(0)
        .build()
        .into()
}

pub fn hook(cfg: &Config) -> Result<Option<String>> {
    // env var wins over webhook_file
    let raw = if let Ok(val) = std::env::var("QFX_DISCORD_WEBHOOK") {
        val
    } else if let Some(path) = &cfg.webhook_file {
        fs::read_to_string(path).context("could not read webhook_file")?
    } else {
        return Ok(None);
    };

    let url = raw.trim();
    ensure!(
        regex::Regex::new(r"^https://discord\.com/api/webhooks/\d+/[a-zA-Z0-9_-]+$")?.is_match(url),
        "invalid Discord webhook URL"
    );
    Ok(Some(url.to_owned()))
}

pub fn send(cfg: &Config, summary: &str, link: Option<&str>) -> Result<()> {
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

    if let Some(url) = hook(cfg)? {
        let content = match link {
            Some(href) => format!("{summary}\n[Open checkout](<{href}>)"),
            None => summary.to_owned(),
        };

        // flags: 4 suppresses link embeds so Discord doesn't try to unfurl the checkout link
        let payload = json!({
            "content": content,
            "allowed_mentions": { "parse": [] },
            "flags": 4,
        });
        let mut resp = http_agent()
            .post(format!("{url}?wait=true"))
            .send_json(payload)
            .map_err(|_| anyhow::anyhow!("Discord webhook request failed"))?;

        let receipt: serde_json::Value = resp
            .body_mut()
            .read_json()
            .map_err(|_| anyhow::anyhow!("could not parse Discord response"))?;
        ensure!(
            receipt["id"].is_string() && receipt["content"] == content,
            "Discord did not confirm message delivery"
        );
        println!("Discord confirmed delivery");
    }

    Ok(())
}

pub fn verify(cfg: &Config) -> Result<()> {
    let Some(url) = hook(cfg)? else {
        println!("Discord disabled");
        return Ok(());
    };

    let mut resp = http_agent()
        .get(&url)
        .call()
        .map_err(|_| anyhow::anyhow!("could not reach Discord webhook"))?;
    let meta: serde_json::Value = resp
        .body_mut()
        .read_json()
        .map_err(|_| anyhow::anyhow!("unexpected Discord webhook response"))?;
    ensure!(meta["id"].is_string(), "Discord did not recognize webhook");

    println!("Discord webhook looks good (no message sent)");
    Ok(())
}

pub fn save_webhook(path: &std::path::Path, url: &str) -> Result<()> {
    let trimmed = url.trim();
    ensure!(
        regex::Regex::new(r"^https://discord\.com/api/webhooks/\d+/[a-zA-Z0-9_-]+$")?
            .is_match(trimmed),
        "invalid Discord webhook URL"
    );
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{trimmed}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn test_ping(cfg: &Config) -> Result<()> {
    ensure!(hook(cfg)?.is_some(), "no Discord webhook configured");
    send(cfg, "seatwatch: Discord webhook test OK", None)
}
