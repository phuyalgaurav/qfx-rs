//! Read-only Khalti Movies watcher. Never books or holds anything — just sends a link.

use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDateTime, NaiveTime};
use regex::Regex;

const DAYS: &str = "all('button[data-testid=today]')";
const SLOTS: &str = "all('button[title*=Available]')";

fn open_day(browser: &mut Browser, url: &str, day_idx: usize) -> Result<()> {
    browser.go(url)?;
    browser.wait(&format!("{DAYS}.length > {day_idx}"))?;
    if day_idx != 0 {
        browser.click(&format!("{DAYS}[{day_idx}]"))?;
    }
    pause(1700);
    Ok(())
}

pub fn scan(cfg: &Config) -> Result<Option<String>> {
    let Some(khalti) = &cfg.khalti else {
        return Ok(None);
    };

    let mut browser = Browser::start(cfg)?;
    let theatre_query = format!("?theatre={}", khalti.theatre);
    browser.go(&format!("https://movies.khalti.com/{theatre_query}"))?;
    browser.wait("/movies? in cinemas/i.test(body)")?;
    pause(1400);

    ensure!(
        browser.text()?.contains(&khalti.name),
        "Khalti page doesn't match configured theatre"
    );

    let movie_links_js = format!(
        r#"all('a[href*="/movie/"]')
  .filter(a => a.href.endsWith({query}) && a.innerText.split('\n').some(t => t.trim().toLowerCase() === {title}))
  .map(a => a.href)"#,
        query = quote(&theatre_query),
        title = quote(&cfg.movie.to_lowercase()),
    );
    let entries: Vec<String> = serde_json::from_value(browser.eval(&movie_links_js)?)?;

    let Some(movie_url) = entries.first() else {
        println!("Khalti: {} not listed at {}", cfg.movie, khalti.name);
        return Ok(None);
    };
    ensure!(
        movie_url.starts_with("https://movies.khalti.com/movie/")
            && entries.iter().all(|u| u == movie_url),
        "ambiguous Khalti movie match"
    );

    open_day(&mut browser, movie_url, 0)?;
    let num_days = browser
        .eval(&format!("{DAYS}.length"))?
        .as_u64()
        .context("could not read Khalti date buttons")? as usize;

    let time_re = Regex::new(r"(?i)^(\d{1,2}:\d\d)\s*([AP]M)")?;
    let stamp_re = Regex::new(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d")?;
    let mut needs_reload = false;

    for day_idx in 0..num_days {
        if day_idx != 0 {
            open_day(&mut browser, movie_url, day_idx)?;
            needs_reload = false;
        }

        let slot_labels: Vec<String> =
            serde_json::from_value(browser.eval(&format!("{SLOTS}.map(text)"))?)?;

        for (slot_idx, label) in slot_labels.iter().enumerate() {
            let Some(cap) = time_re.captures(label) else {
                continue;
            };
            let show_time =
                NaiveTime::parse_from_str(&format!("{} {}", &cap[1], &cap[2]), "%I:%M %p")?;
            if !cfg.allows(show_time) {
                continue;
            }

            if needs_reload {
                open_day(&mut browser, movie_url, day_idx)?;
            }

            let slot_el = format!("{SLOTS}[{slot_idx}]");
            ensure!(
                browser.eval(&format!("text({slot_el})"))? == label.as_str(),
                "Khalti showtime list changed while scanning"
            );
            browser.click(&slot_el)?;
            needs_reload = true;

            browser.wait("all('[role=gridcell]').length")?;
            let map_url = browser.url()?;

            // Khalti seat-map URLs end with `<numeric_id>:<theatre_slug>`
            let show_id = map_url.rsplit('/').next().unwrap();
            let Some(numeric_part) = show_id.strip_suffix(&format!(":{}", khalti.slug)) else {
                continue;
            };
            if numeric_part.parse::<u64>().is_err() {
                continue;
            }

            let body = browser.text()?;
            let stamp = stamp_re
                .find(&body)
                .context("could not find show timestamp on Khalti seat map")?
                .as_str();
            let dt = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S")?;

            if !body.contains(&cfg.movie)
                || !body.contains(&khalti.name)
                || !cfg.date_ok(dt.date())
                || dt.time() != show_time
            {
                continue;
            }

            let targets = cfg.target_seats();
            let mut all_free = !targets.is_empty();
            for seat in &targets {
                let aria_label = format!("Seat {}, Available", seat.replace('-', ""));
                let seat_count = browser.eval(&format!(
                    "all('[role=gridcell]').filter(e => e.getAttribute('aria-label') === {}).length",
                    quote(&aria_label)
                ))?;
                if seat_count != 1 {
                    all_free = false;
                    break;
                }
            }
            if all_free {
                let msg = format!(
                    "{} | {} | {dt} NPT\n{} available (no hold). [Sign in to book](<https://web.khalti.com/#/?showId={show_id}>) | [Seat map](<{map_url}>)",
                    cfg.movie,
                    khalti.name,
                    targets.join(", ")
                );
                return Ok(Some(msg));
            }
        }
    }

    println!("Khalti: no matching seat");
    Ok(None)
}
