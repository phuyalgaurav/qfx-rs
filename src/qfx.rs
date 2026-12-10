use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, NaiveTime};

const DATES: &str = "all('article.booking_date_n_day')";

#[derive(Debug)]
pub struct Show {
    pub id: String,
    pub date: NaiveDate,
    pub time: NaiveTime,
    pub element: String,
}

fn open_listing(browser: &mut Browser, cfg: &Config) -> Result<usize> {
    browser.go(&cfg.listing())?;
    browser.wait(
        "body.includes('No shows found') || (body.includes('Select Cinemas') && all('article.booking_date_n_day').length)",
    )?;

    let body = browser.text()?;
    ensure!(body.contains(&cfg.movie), "QFX page doesn't match configured movie");

    if body.contains("No shows found") {
        return Ok(0);
    }

    let count = browser
        .eval(&format!("{DATES}.length"))?
        .as_u64()
        .context("could not count date tabs")? as usize;
    Ok(count)
}

pub fn scan(browser: &mut Browser, cfg: &Config, _only: Option<&str>) -> Result<Option<Show>> {
    browser.go(&cfg.listing())?;
    browser.wait("body.includes('Cities')")?;
    browser.click(&format!(
        "all('*').filter(e => text(e) === {}).at(-1)",
        quote(&cfg.city)
    ))?;
    pause(2200);

    let num_dates = open_listing(browser, cfg)?;
    println!("QFX: {num_dates} dates for {}", cfg.movie);
    Ok(None)
}
