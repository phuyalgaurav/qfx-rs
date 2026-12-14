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

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Partner {
    pub theatre: String,
    pub name: String,
    pub slug: String,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub campaign: String,
    pub movie: String,
    pub movie_id: u32,
    #[serde(default)]
    pub watch_unreleased: bool,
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
    pub khalti: Option<Partner>,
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
        cfg.seat = cfg.seat.to_ascii_uppercase();
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut normalized = self.clone();
        normalized.seat = normalized.seat.to_ascii_uppercase();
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
        ensure!(
            regex::Regex::new("^[A-Z]+-[1-9][0-9]*$")?.is_match(&self.seat),
            "seat should look like J-8"
        );
        ensure!(
            parse_time(&self.start)? <= parse_time(&self.end)?,
            "start time must be <= end time"
        );

        for d in &self.dates {
            NaiveDate::parse_from_str(d, "%Y-%m-%d")?;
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

        if let Some(k) = &self.khalti {
            ensure!(
                is_valid_key(&k.theatre) && is_valid_key(&k.slug) && !k.name.is_empty(),
                "invalid [khalti] config"
            );
        }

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
