use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Alert,
    Checkout,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize, Serialize, Clone, PartialEq)]
pub struct NotifyEvents {
    #[serde(default)]
    pub on_pass: bool,
    #[serde(default = "default_true")]
    pub on_checkout: bool,
    #[serde(default = "default_true")]
    pub on_retry: bool,
    #[serde(default = "default_true")]
    pub on_warnings: bool,
    #[serde(default = "default_true")]
    pub on_release: bool,
    #[serde(default)]
    pub on_error: bool,
}

impl Default for NotifyEvents {
    fn default() -> Self {
        Self {
            on_pass: false,
            on_checkout: true,
            on_retry: true,
            on_warnings: true,
            on_release: true,
            on_error: false,
        }
    }
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Config {
    pub campaign: String,
    pub movie: String,
    pub movie_id: u32,
    #[serde(default)]
    pub watch_unreleased: bool,
    #[serde(default)]
    pub first_day_first_show: bool,
    pub city: String,
    pub city_id: u32,
    pub cinema: String,
    pub seat: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seats: Vec<String>,
    pub start: String,
    pub end: String,
    pub dates: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_price: Option<u32>,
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
    #[serde(default)]
    pub notify: NotifyEvents,
}

fn is_valid_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn parse_time(s: &str) -> Result<NaiveTime> {
    Ok(NaiveTime::parse_from_str(s, "%H:%M")?)
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path).context("failed to read config file")?;
        let mut cfg: Self = toml::from_str(&raw)
            .map_err(|err| anyhow::anyhow!("invalid TOML: {}", err.message()))?;
        cfg.normalize_seats();
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn normalize_seats(&mut self) {
        self.seat = self.seat.trim().to_ascii_uppercase();
        let mut list: Vec<String> = self
            .seats
            .iter()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .collect();
        if !list.is_empty() {
            // dedupe while preserving order
            let mut deduped = Vec::with_capacity(list.len());
            for s in list.drain(..) {
                if !deduped.contains(&s) {
                    deduped.push(s);
                }
            }
            self.seat = deduped[0].clone();
            self.seats = if deduped.len() > 1 {
                deduped
            } else {
                Vec::new()
            };
        }
    }

    pub fn target_seats(&self) -> Vec<String> {
        if !self.seats.is_empty() {
            return self
                .seats
                .iter()
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        let single = self.seat.trim().to_ascii_uppercase();
        if single.is_empty() {
            Vec::new()
        } else {
            vec![single]
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut normalized = self.clone();
        normalized.normalize_seats();
        normalized.validate()?;
        let body = toml::to_string_pretty(&normalized)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(body.as_bytes())?;
        tmp.persist(path)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            is_valid_key(&self.campaign)
                && (self.movie_id > 0 || self.watch_unreleased)
                && self.city_id > 0,
            "invalid campaign name or movie/city id"
        );
        ensure!(
            [&self.movie, &self.city, &self.cinema]
                .iter()
                .all(|s| !s.trim().is_empty()),
            "movie, city, and cinema must not be empty"
        );

        let seat_re = regex::Regex::new("^[A-Z]+-[1-9][0-9]*$")?;
        let targets = self.target_seats();
        ensure!(
            (1..=6).contains(&targets.len()),
            "choose between 1 and 6 seats"
        );
        for s in &targets {
            ensure!(seat_re.is_match(s), "seat '{s}' should look like J-8");
        }
        ensure!(
            parse_time(&self.start)? <= parse_time(&self.end)?,
            "start time must be <= end time"
        );

        for d in &self.dates {
            NaiveDate::parse_from_str(d, "%Y-%m-%d")?;
        }
        if let Some(limit) = self.max_price {
            ensure!(limit > 0, "max_price must be > 0");
        }

        ensure!(
            self.interval_secs >= 30 && (5..=180).contains(&self.timeout_secs),
            "interval must be >= 30s and timeout between 5 and 180s"
        );
        ensure!(
            (1..=2).contains(&self.max_attempts)
                && self.retry_after_secs <= self.retry_window_secs
                && self.retry_window_secs <= 3600,
            "invalid retry settings"
        );
        ensure!(
            self.mode == Mode::Alert || self.accept_terms,
            "checkout mode requires accept_terms = true"
        );

        Ok(())
    }

    pub fn listing(&self) -> String {
        format!(
            "https://www.qfxcinemas.com/now-showing-booking/{}/{}/",
            self.movie_id, self.city_id
        )
    }

    pub fn allows(&self, t: NaiveTime) -> bool {
        let start = parse_time(&self.start).unwrap();
        let end = parse_time(&self.end).unwrap();
        start <= t && t <= end
    }

    pub fn date_ok(&self, d: NaiveDate) -> bool {
        self.dates.is_empty() || self.dates.contains(&d.to_string())
    }

    pub fn allows_price(max_price: Option<u32>, price: Option<u32>) -> bool {
        match max_price {
            None => true,
            Some(limit) => price.is_some_and(|p| p <= limit),
        }
    }
}

#[cfg(test)]
pub fn example() -> Config {
    toml::from_str(include_str!("../example.toml")).unwrap()
}

#[test]
fn boundaries() {
    let mut cfg = example();
    cfg.validate().unwrap();

    let cases = [
        ("17:59", false),
        ("18:00", true),
        ("18:59", true),
        ("19:00", true),
        ("19:01", false),
    ];
    for (time_str, expected) in cases {
        assert_eq!(cfg.allows(parse_time(time_str).unwrap()), expected);
    }

    // checkout mode without accept_terms should fail
    cfg.mode = Mode::Checkout;
    assert!(cfg.validate().is_err());

    cfg.accept_terms = true;
    cfg.max_attempts = 3;
    assert!(cfg.validate().is_err());
}

#[test]
fn bad_seat_and_reversed_window() {
    let mut cfg = example();
    cfg.seat = "J8".into();
    assert!(cfg.validate().is_err());

    let mut cfg = example();
    cfg.start = "20:00".into();
    cfg.end = "18:00".into();
    assert!(cfg.validate().is_err());
}

#[test]
fn unreleased_movie_allowed_without_id() {
    let mut cfg = example();
    cfg.movie_id = 0;
    cfg.watch_unreleased = false;
    assert!(cfg.validate().is_err());

    cfg.watch_unreleased = true;
    assert!(cfg.validate().is_ok());
}

#[test]
fn multi_seat_validation() {
    let mut cfg = example();
    cfg.seats = vec!["j-8".into(), "j-9".into(), "J-8".into()];
    cfg.normalize_seats();
    assert_eq!(cfg.target_seats(), vec!["J-8", "J-9"]);
    assert_eq!(cfg.seat, "J-8");
    assert!(cfg.validate().is_ok());

    cfg.seats = vec!["J-1", "J-2", "J-3", "J-4", "J-5", "J-6", "J-7"]
        .into_iter()
        .map(String::from)
        .collect();
    assert!(cfg.validate().is_err());
}

#[test]
fn price_filter_bounds() {
    let mut cfg = example();
    assert!(Config::allows_price(cfg.max_price, Some(1200)));
    assert!(Config::allows_price(cfg.max_price, None));

    cfg.max_price = Some(0);
    assert!(cfg.validate().is_err());

    cfg.max_price = Some(600);
    assert!(cfg.validate().is_ok());
    assert!(Config::allows_price(cfg.max_price, Some(450)));
    assert!(Config::allows_price(cfg.max_price, Some(600)));
    assert!(!Config::allows_price(cfg.max_price, Some(601)));
    assert!(!Config::allows_price(cfg.max_price, None));
}

#[test]
fn notify_events_defaults() {
    let cfg = example();
    assert!(!cfg.notify.on_pass);
    assert!(cfg.notify.on_checkout);
    assert!(cfg.notify.on_retry);
    assert!(cfg.notify.on_warnings);
    assert!(cfg.notify.on_release);
    assert!(!cfg.notify.on_error);
}

#[test]
fn fdfs_default_false() {
    let cfg = example();
    assert!(!cfg.first_day_first_show);
}
