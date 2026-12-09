use crate::config::Config;
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::fs;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

struct ChromeProc {
    child: Child,
    profile_dir: tempfile::TempDir,
}

impl Drop for ChromeProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

pub fn find_devtools_endpoint(cfg: &Config) -> Result<(u16, String, ChromeProc)> {
    // fresh temp profile each run so cookies/storage don't leak across sessions
    let profile_dir = tempfile::tempdir()?;
    let default_bin = if cfg!(target_os = "macos") {
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    } else {
        "google-chrome"
    };

    let mut cmd = Command::new(cfg.chrome.clone().unwrap_or_else(|| default_bin.into()));
    if cfg.headless {
        cmd.arg("--headless=new");
    }
    cmd.arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--remote-debugging-port=0",
            "--window-size=1440,1000",
            "about:blank",
        ]);

    let child = cmd
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .spawn()
        .context("failed to launch Chrome (check `chrome` path in config)")?;

    let mut proc = ChromeProc { child, profile_dir };
    let timeout = Duration::from_secs(cfg.timeout_secs);
    let started = Instant::now();

    loop {
        ensure!(
            proc.child.try_wait()?.is_none(),
            "Chrome exited during startup"
        );
        ensure!(started.elapsed() < timeout, "timed out waiting for Chrome");
        pause(100);

        let Ok(port_file) = fs::read_to_string(proc.profile_dir.path().join("DevToolsActivePort"))
        else {
            continue;
        };
        let port: u16 = port_file
            .lines()
            .next()
            .context("DevToolsActivePort is empty")?
            .parse()?;

        let Ok(mut resp) = ureq::get(format!("http://127.0.0.1:{port}/json/list")).call() else {
            continue;
        };
        let pages: Vec<Value> = resp.body_mut().read_json()?;
        if let Some(ws_url) = pages
            .iter()
            .find(|p| p["type"] == "page")
            .and_then(|p| p["webSocketDebuggerUrl"].as_str())
        {
            return Ok((port, ws_url.to_owned(), proc));
        }
    }
}
