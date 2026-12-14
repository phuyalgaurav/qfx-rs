use crate::browser::Browser;
use crate::config::Config;
use crate::{notify, qfx};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const INDEX_HTML: &str = include_str!("ui.html");
const EXAMPLE_TOML: &str = include_str!("../example.toml");
const MAX_LOGS: usize = 250;

struct WatchProc {
    child: Option<Child>,
    logs: Arc<Mutex<VecDeque<String>>>,
}

impl WatchProc {
    fn new() -> Self {
        Self {
            child: None,
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOGS))),
        }
    }

    fn is_running(&mut self) -> Option<u32> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(None) => Some(child.id()),
            _ => {
                self.child = None;
                None
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            push_log(&self.logs, "[ui] watcher stopped");
        }
    }
}

impl Drop for WatchProc {
    fn drop(&mut self) {
        self.stop();
    }
}

struct App {
    config_path: PathBuf,
    state_dir: PathBuf,
    watcher: Mutex<WatchProc>,
}

fn push_log(logs: &Arc<Mutex<VecDeque<String>>>, line: impl Into<String>) {
    if let Ok(mut buf) = logs.lock() {
        if buf.len() >= MAX_LOGS {
            buf.pop_front();
        }
        buf.push_back(line.into());
    }
}

fn pipe_reader<R: Read + Send + 'static>(
    reader: R,
    logs: Arc<Mutex<VecDeque<String>>>,
    prefix: &'static str,
) {
    thread::spawn(move || {
        let br = BufReader::new(reader);
        for line in br.lines().map_while(Result::ok) {
            push_log(&logs, format!("{prefix}{line}"));
        }
    });
}

pub fn serve(
    config_path: PathBuf,
    state_dir: PathBuf,
    port: u16,
    open_browser: bool,
) -> Result<()> {
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .with_context(|| format!("could not bind local UI server on {addr}"))?;
    let url = format!("http://{addr}");

    println!("seatwatch UI running at {url} (Ctrl+C to stop)");

    if open_browser {
        if cfg!(target_os = "macos") {
            let _ = Command::new("open").arg(&url).status();
        } else if cfg!(target_os = "linux") {
            let _ = Command::new("xdg-open").arg(&url).status();
        }
    }

    let app = Arc::new(App {
        config_path,
        state_dir,
        watcher: Mutex::new(WatchProc::new()),
    });

    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let app = Arc::clone(&app);
        thread::spawn(move || {
            let _ = handle_conn(stream, &app);
        });
    }

    Ok(())
}

struct HttpRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;

    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            bail!("empty request");
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if raw.len() > 65_536 {
            bail!("headers too large");
        }
    }

    let head = std::str::from_utf8(&raw[..header_end]).context("invalid HTTP headers")?;
    let mut lines = head.lines();
    let request_line = lines.next().context("missing request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().context("missing method")?.to_owned();
    let full_path = parts.next().context("missing path")?;
    let path = full_path.split('?').next().unwrap_or(full_path).to_owned();

    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }

    if content_len > 1_048_576 {
        bail!("request body too large");
    }

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_len {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_len);

    Ok(HttpRequest { method, path, body })
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn write_json(stream: &mut TcpStream, status: &str, payload: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(payload)?;
    write_response(stream, status, "application/json; charset=utf-8", &bytes)
}

fn handle_conn(mut stream: TcpStream, app: &App) -> Result<()> {
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };

    if req.method == "GET" && (req.path == "/" || req.path == "/index.html") {
        return write_response(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            INDEX_HTML.as_bytes(),
        );
    }

    let result = match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/config") => api_get_config(app),
        ("POST", "/api/config") => api_save_config(app, &req.body),
        ("GET", "/api/movies") | ("POST", "/api/movies") => api_movies(),
        ("POST", "/api/shows") => api_shows(&req.body),
        ("POST", "/api/seats") => api_seats(&req.body),
        ("POST", "/api/check") => api_check(&req.body),
        ("POST", "/api/watch/start") => api_watch_start(app, &req.body),
        ("POST", "/api/watch/stop") => api_watch_stop(app),
        ("GET", "/api/watch/status") => api_watch_status(app),
        ("POST", "/api/discord/save") => api_discord_save(app, &req.body),
        ("POST", "/api/discord/test") => api_discord_test(app, &req.body),
        _ => {
            return write_json(
                &mut stream,
                "404 Not Found",
                &json!({ "error": "not found" }),
            );
        }
    };

    match result {
        Ok(val) => write_json(&mut stream, "200 OK", &val),
        Err(err) => write_json(
            &mut stream,
            "400 Bad Request",
            &json!({ "error": format!("{err:#}") }),
        ),
    }
}

fn load_or_example(path: &Path) -> Result<(Config, bool)> {
    if path.exists() {
        Ok((Config::load(path)?, false))
    } else {
        let cfg: Config = toml::from_str(EXAMPLE_TOML)?;
        Ok((cfg, true))
    }
}

fn read_saved_link(state_dir: &Path, campaign: &str) -> Option<String> {
    let raw = fs::read_to_string(state_dir.join(campaign).join("checkout.url")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn api_get_config(app: &App) -> Result<Value> {
    let (cfg, from_example) = load_or_example(&app.config_path)?;
    let discord_ok = notify::hook(&cfg).ok().flatten().is_some();
    let saved_link = read_saved_link(&app.state_dir, &cfg.campaign);
    Ok(json!({
        "config": cfg,
        "config_path": app.config_path.display().to_string(),
        "from_example": from_example,
        "discord_configured": discord_ok,
        "saved_link": saved_link,
    }))
}

fn api_save_config(app: &App, body: &[u8]) -> Result<Value> {
    let mut cfg: Config = serde_json::from_slice(body).context("invalid config JSON")?;
    cfg.normalize_seats();
    cfg.save(&app.config_path)?;
    let discord_ok = notify::hook(&cfg).ok().flatten().is_some();
    Ok(json!({
        "ok": true,
        "config": cfg,
        "discord_configured": discord_ok,
    }))
}

fn api_movies() -> Result<Value> {
    let data = qfx::catalog()?;
    Ok(serde_json::to_value(data)?)
}

fn api_shows(body: &[u8]) -> Result<Value> {
    let mut cfg: Config = serde_json::from_slice(body).context("invalid config JSON")?;
    cfg.headless = true;
    let mut browser = Browser::start(&cfg)?;
    let dates = qfx::list_shows(&mut browser, &cfg)?;
    Ok(json!({ "dates": dates }))
}

#[derive(Deserialize)]
struct SeatsReq {
    config: Config,
    date_index: usize,
    time: String,
}

fn api_seats(body: &[u8]) -> Result<Value> {
    let mut req: SeatsReq = serde_json::from_slice(body).context("invalid seats request")?;
    req.config.headless = true;
    let mut browser = Browser::start(&req.config)?;
    let map = qfx::fetch_seat_map(&mut browser, &req.config, req.date_index, &req.time)?;
    Ok(serde_json::to_value(map)?)
}

#[derive(Deserialize)]
struct CheckReq {
    config: Config,
}

fn api_check(body: &[u8]) -> Result<Value> {
    let mut req: CheckReq = serde_json::from_slice(body).context("invalid check request")?;
    req.config.normalize_seats();
    req.config.validate()?;

    let mut messages = Vec::new();
    let mut found = false;

    let mut browser = Browser::start(&req.config)?;
    match qfx::scan(&mut browser, &req.config, None) {
        Ok(Some(show)) => {
            found = true;
            messages.push(format!(
                "QFX: {} {} {} {} AVAILABLE (schedule {})",
                req.config.cinema,
                show.date,
                show.time,
                req.config.target_seats().join(", "),
                show.id
            ));
        }
        Ok(None) => {
            if req.config.movie_id == 0 && req.config.watch_unreleased {
                messages.push(format!(
                    "QFX: {} is not open for booking yet (unreleased watcher active)",
                    req.config.movie
                ));
            } else {
                messages.push("QFX: no matching available seat right now".into());
            }
        }
        Err(err) => messages.push(format!("QFX error: {err:#}")),
    }

    Ok(json!({ "found": found, "messages": messages }))
}

#[derive(Deserialize, Default)]
struct StartReq {
    #[serde(default)]
    config: Option<Config>,
}

fn api_watch_start(app: &App, body: &[u8]) -> Result<Value> {
    let req: StartReq = if body.is_empty() {
        StartReq::default()
    } else {
        serde_json::from_slice(body).context("invalid start request")?
    };

    if let Some(mut cfg) = req.config {
        cfg.normalize_seats();
        cfg.save(&app.config_path)?;
    } else {
        Config::load(&app.config_path)?;
    }

    let mut watcher = app.watcher.lock().unwrap();
    if let Some(pid) = watcher.is_running() {
        return Ok(json!({ "running": true, "pid": pid }));
    }

    let exe = std::env::current_exe().context("could not locate seatwatch binary")?;
    let mut child = Command::new(exe)
        .args(["watch", "--config"])
        .arg(&app.config_path)
        .arg("--state")
        .arg(&app.state_dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to spawn watcher process")?;

    let pid = child.id();
    push_log(&watcher.logs, format!("[ui] started watcher (pid {pid})"));
    if let Some(out) = child.stdout.take() {
        pipe_reader(out, Arc::clone(&watcher.logs), "");
    }
    if let Some(err) = child.stderr.take() {
        pipe_reader(err, Arc::clone(&watcher.logs), "[err] ");
    }
    watcher.child = Some(child);

    Ok(json!({ "running": true, "pid": pid }))
}

fn api_watch_stop(app: &App) -> Result<Value> {
    let mut watcher = app.watcher.lock().unwrap();
    watcher.stop();
    Ok(json!({ "running": false }))
}

fn api_watch_status(app: &App) -> Result<Value> {
    let mut watcher = app.watcher.lock().unwrap();
    let pid = watcher.is_running();
    let logs: Vec<String> = watcher
        .logs
        .lock()
        .map(|b| b.iter().cloned().collect())
        .unwrap_or_default();
    let saved_link = load_or_example(&app.config_path)
        .ok()
        .and_then(|(cfg, _)| read_saved_link(&app.state_dir, &cfg.campaign));

    Ok(json!({
        "running": pid.is_some(),
        "pid": pid,
        "logs": logs,
        "saved_link": saved_link,
    }))
}

#[derive(Deserialize)]
struct DiscordSaveReq {
    #[serde(default)]
    webhook_url: String,
    #[serde(default)]
    clear: bool,
}

fn default_webhook_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".config/seatwatch/discord")
}

fn api_discord_save(app: &App, body: &[u8]) -> Result<Value> {
    let req: DiscordSaveReq = serde_json::from_slice(body).context("invalid Discord request")?;
    let (mut cfg, _) = load_or_example(&app.config_path)?;

    if req.clear {
        cfg.webhook_file = None;
        cfg.save(&app.config_path)?;
        return Ok(json!({
            "ok": true,
            "webhook_file": null,
            "discord_configured": notify::hook(&cfg).ok().flatten().is_some(),
        }));
    }

    let path = cfg
        .webhook_file
        .clone()
        .unwrap_or_else(default_webhook_path);
    notify::save_webhook(&path, &req.webhook_url)?;
    cfg.webhook_file = Some(path.clone());
    cfg.save(&app.config_path)?;

    Ok(json!({
        "ok": true,
        "webhook_file": path.display().to_string(),
        "discord_configured": true,
    }))
}

#[derive(Deserialize, Default)]
struct DiscordTestReq {
    #[serde(default)]
    config: Option<Config>,
}

fn api_discord_test(app: &App, body: &[u8]) -> Result<Value> {
    let req: DiscordTestReq = if body.is_empty() {
        DiscordTestReq::default()
    } else {
        serde_json::from_slice(body).context("invalid Discord test request")?
    };
    let cfg = match req.config {
        Some(c) => c,
        None => load_or_example(&app.config_path)?.0,
    };
    notify::test_ping(&cfg)?;
    Ok(json!({ "ok": true }))
}

#[test]
fn parse_http_post_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let client_thread = thread::spawn(move || {
        let mut c = TcpStream::connect(addr).unwrap();
        let body = r#"{"city":"Kathmandu"}"#;
        write!(
            c,
            "POST /api/movies?foo=1 HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });

    let (mut server, _) = listener.accept().unwrap();
    let req = read_request(&mut server).unwrap();
    client_thread.join().unwrap();

    assert_eq!(req.method, "POST");
    assert_eq!(req.path, "/api/movies");
    assert_eq!(
        std::str::from_utf8(&req.body).unwrap(),
        r#"{"city":"Kathmandu"}"#
    );
}
