use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, NaiveTime};

const DATES: &str = "all('article.booking_date_n_day')";
const TIMES: &str = "all('.show-time-flow')";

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

fn read_showtimes(browser: &mut Browser, cfg: &Config, date_idx: usize) -> Result<Vec<String>> {
    let tab = format!("{DATES}[{date_idx}]");
    if browser.eval(&format!("{tab}.classList.contains('active')"))? != true {
        browser.click(&tab)?;
        // give the SPA a moment to reload showtimes for the new day
        pause(1500);
    }

    browser.wait("body.includes('Select Cinemas') && !body.includes('Loading...')")?;

    let selected_expr = format!(
        "body.split('Select Language').at(-1).includes({})",
        quote(&cfg.cinema.to_uppercase())
    );
    if browser.eval(&selected_expr)? != true {
        let mall_el = format!(
            "all('*').filter(e => text(e) === {}).at(-1)",
            quote(&cfg.cinema)
        );
        if browser.eval(&format!("!!{mall_el}"))? != true {
            return Ok(Vec::new());
        }
        browser.click(&mall_el)?;
        browser.wait(&selected_expr)?;
    }

    pause(400);
    let raw = browser.eval(&format!("{TIMES}.map(text)"))?;
    Ok(serde_json::from_value(raw)?)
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

    for idx in 0..num_dates {
        if idx > 0 {
            open_listing(browser, cfg)?;
        }
        let times = read_showtimes(browser, cfg, idx)?;
        println!("QFX day {idx}: {times:?}");
    }

    Ok(None)
}
