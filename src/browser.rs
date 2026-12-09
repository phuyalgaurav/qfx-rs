use crate::config::Config;
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::fs;
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket, client};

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

pub struct Browser {
    socket: WebSocket<TcpStream>,
    _proc: ChromeProc,
    next_id: u64,
    timeout: Duration,
    last_layout: Option<(String, String)>,
}

pub fn pause(ms: u64) {
    sleep(Duration::from_millis(ms));
}

pub fn quote(s: &str) -> String {
    json!(s).to_string()
}

impl Browser {
    pub fn start(cfg: &Config) -> Result<Self> {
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

        let (port, ws_url) = loop {
            ensure!(
                proc.child.try_wait()?.is_none(),
                "Chrome exited during startup"
            );
            ensure!(started.elapsed() < timeout, "timed out waiting for Chrome");
            pause(100);

            let Ok(port_file) =
                fs::read_to_string(proc.profile_dir.path().join("DevToolsActivePort"))
            else {
                continue;
            };
            let port: u16 = port_file
                .lines()
                .next()
                .context("DevToolsActivePort is empty")?
                .parse()?;

            let Ok(mut resp) = ureq::get(format!("http://127.0.0.1:{port}/json/list")).call()
            else {
                continue;
            };
            let pages: Vec<Value> = resp.body_mut().read_json()?;
            if let Some(ws) = pages
                .iter()
                .find(|p| p["type"] == "page")
                .and_then(|p| p["webSocketDebuggerUrl"].as_str())
            {
                break (port, ws.to_owned());
            }
        };

        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        let (socket, _) = client(ws_url.as_str(), stream)?;

        let mut browser = Self {
            socket,
            _proc: proc,
            next_id: 0,
            timeout,
            last_layout: None,
        };
        browser.call("Network.enable", json!({}))?;
        // force Nepal time so dates/showtimes always line up with QFX & Khalti
        browser.call(
            "Emulation.setTimezoneOverride",
            json!({ "timezoneId": "Asia/Kathmandu" }),
        )?;
        Ok(browser)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let payload = json!({
            "id": self.next_id,
            "method": method,
            "params": params,
        });
        self.socket.send(Message::Text(payload.to_string().into()))?;

        let started = Instant::now();
        while started.elapsed() < self.timeout {
            let msg = self.socket.read()?;
            if !msg.is_text() {
                continue;
            }
            let val: Value = serde_json::from_str(msg.to_text()?)?;
            if val["id"] == self.next_id {
                ensure!(
                    val.get("error").is_none(),
                    "CDP command failed: {method}"
                );
                return Ok(val["result"].clone());
            }

            // sniff QFX's seat-layout API call as events stream by
            if val["method"] == "Network.responseReceived" {
                let params = &val["params"];
                if let Some((_, schedule_id)) = params["response"]["url"]
                    .as_str()
                    .and_then(|u| u.split_once("/seat-layout/"))
                    && !schedule_id.is_empty()
                    && schedule_id.bytes().all(|b| b.is_ascii_digit())
                {
                    let req_id = params["requestId"].as_str().unwrap_or_default().to_owned();
                    self.last_layout = Some((req_id, schedule_id.to_owned()));
                }
            }
        }

        bail!("CDP command timed out: {method}")
    }

    pub fn layout(&mut self) -> Result<(String, Value)> {
        let (req_id, schedule_id) = self
            .last_layout
            .take()
            .context("did not capture seat-layout response")?;
        let resp = self.call("Network.getResponseBody", json!({ "requestId": req_id }))?;
        let body = resp["body"].as_str().context("seat-layout body missing")?;
        let parsed: Value = serde_json::from_str(body)?;
        Ok((schedule_id, parsed))
    }

    pub fn eval(&mut self, expr: &str) -> Result<Value> {
        let script = format!(
            r#"(() => {{
  const all = s => [...document.querySelectorAll(s)].filter(e => e.getClientRects().length);
  const text = e => (e.innerText || '').trim().replace(/\s+/g, ' ');
  const exact = t => all('button,a,span,div,p,label,li,h5,h6').filter(e => text(e) === t).at(-1);
  const click = e => {{ if (!e || e.disabled) return false; e.click(); return true; }};
  const body = document.body?.innerText || '';
  return ({expr});
}})()"#
        );

        let res = self.call(
            "Runtime.evaluate",
            json!({
                "expression": script,
                "returnByValue": true,
                "userGesture": true,
            }),
        )?;
        ensure!(
            res.get("exceptionDetails").is_none(),
            "JS exception while evaluating browser expression"
        );
        Ok(res["result"]["value"].clone())
    }

    pub fn wait(&mut self, expr: &str) -> Result<()> {
        let started = Instant::now();
        let check = format!(
            "(/verify you are human|performing security verification/i.test(body) ? 'verification' : Boolean({expr}))"
        );
        while started.elapsed() < self.timeout {
            match self.eval(&check) {
                Ok(Value::Bool(true)) => return Ok(()),
                Ok(Value::String(_)) => bail!("site is asking for human verification"),
                _ => pause(250),
            }
        }

        let snippet: String = expr.chars().take(70).collect();
        bail!("timed out waiting for: {snippet}")
    }

    pub fn go(&mut self, url: &str) -> Result<()> {
        self.last_layout = None;
        self.call("Page.navigate", json!({ "url": url }))?;
        self.wait(&format!(
            "location.href === {} && document.readyState !== 'loading'",
            quote(url)
        ))
    }

    pub fn text(&mut self) -> Result<String> {
        let raw = self.eval("body")?;
        let collapsed = raw
            .as_str()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        Ok(collapsed)
    }

    pub fn url(&mut self) -> Result<String> {
        Ok(self
            .eval("location.href")?
            .as_str()
            .context("could not read location.href")?
            .to_string())
    }

    pub fn click(&mut self, el: &str) -> Result<()> {
        self.wait(&format!("!!({el})"))?;
        ensure!(
            self.eval(&format!("click({el})"))? == true,
            "element not clickable"
        );
        Ok(())
    }
}
