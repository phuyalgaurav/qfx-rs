use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, NaiveTime};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

const DATES: &str = "all('article.booking_date_n_day')";
const TIMES: &str = "all('.show-time-flow')";
const QFX_API_BASE: &str = "https://website-api.qfxcinemas.com/api/v3/external";

#[derive(Debug, Clone, Serialize)]
pub struct MovieEntry {
    pub title: String,
    pub movie_id: Option<u32>,
    pub status: String,
    pub poster: Option<String>,
    pub genre: String,
    pub language: String,
    pub rating: String,
    pub release_date: String,
    pub available_dates: Vec<String>,
    pub available_cinemas: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CinemaEntry {
    pub name: String,
    pub cinema_id: u32,
    pub city: String,
    pub location: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogData {
    pub movies: Vec<MovieEntry>,
    pub cinemas: Vec<CinemaEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DateShows {
    pub index: usize,
    pub label: String,
    pub cinemas: Vec<String>,
    pub times: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeatCell {
    pub name: String,
    pub label: String,
    pub row: String,
    pub row_num: u64,
    pub col_num: u64,
    pub status: String,
    pub category: String,
    pub price: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeatMapData {
    pub schedule_id: String,
    pub date: String,
    pub time: String,
    pub cinema: String,
    pub movie: String,
    pub seats: Vec<SeatCell>,
}

#[derive(Debug)]
pub struct Show {
    pub id: String,
    pub date: NaiveDate,
    pub time: NaiveTime,
    pub elements: Vec<(String, String)>,
}

fn extract_price(rec: &Value) -> Option<u32> {
    let raw = rec
        .get("seat_price")
        .or_else(|| {
            rec["rate_card_group"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|r| r.get("rc_total_amount"))
        })
        .or_else(|| rec["posSeatPrice"].get("seat_price"))?;

    if let Some(n) = raw.as_u64() {
        Some(n as u32)
    } else if let Some(f) = raw.as_f64() {
        (f >= 0.0).then_some(f.round() as u32)
    } else {
        raw.as_str().and_then(|s| s.trim().parse::<u32>().ok())
    }
}

fn find_available_seat(
    layout: &Value,
    seat: &str,
    max_price: Option<u32>,
) -> Result<Option<(String, Option<u32>)>> {
    let records = layout["Records"]
        .as_array()
        .context("missing Records array in seat layout")?;

    let compact = seat.replace('-', "");
    let matches: Vec<_> = records
        .iter()
        .filter(|r| r["sl_seat_name"] == compact)
        .collect();
    if matches.len() != 1 {
        return Ok(None);
    }

    let rec = matches[0];
    if rec["is_booking_done"] != false
        || rec["covidBlocked"] != false
        || rec["isVipReserved"] != false
        || rec["srt_multi_select"] != "N"
        || rec["srt_seat_capacity"] != 1
    {
        return Ok(None);
    }

    let price = extract_price(rec);
    if !Config::allows_price(max_price, price) {
        return Ok(None);
    }

    // QFX rows sometimes run right-to-left, so we index into the row table via sl_col_num
    // and double check both total column count and the clickable seat icon
    let row_label = quote(seat.split_once('-').context("missing row prefix")?.0);
    let row_width = records
        .iter()
        .filter(|r| r["sl_row_num"] == rec["sl_row_num"])
        .filter_map(|r| r["sl_col_num"].as_u64())
        .max()
        .context("could not compute row width")?;
    let col = rec["sl_col_num"].as_u64().context("missing sl_col_num")?;
    ensure!(col > 0 && col <= row_width, "seat column out of bounds");

    let icon = quote(
        rec["srt_online_image_url"]
            .as_str()
            .context("missing seat icon url")?,
    );

    Ok(Some((
        format!(
            r#"(() => {{
  const rows = all('.seat_plan .seat_cell span').filter(e => text(e) === {row_label});
  if (rows.length !== 1) return null;
  const cells = rows[0].closest('tr').querySelector('table').rows[0].cells;
  const img = cells[{col} - 1]?.querySelector('img');
  return cells.length === {row_width} && img && getComputedStyle(img).cursor === 'pointer' && img.src.endsWith({icon}) ? img : null;
}})()"#
        ),
        price,
    )))
}

fn open_listing(browser: &mut Browser, cfg: &Config) -> Result<usize> {
    browser.go(&cfg.listing())?;
    browser.wait(
        "body.includes('No shows found') || (body.includes('Select Cinemas') && all('article.booking_date_n_day').length)",
    )?;

    let body = browser.text()?;
    ensure!(
        body.contains(&cfg.movie),
        "QFX page doesn't match configured movie"
    );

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

fn ensure_city(browser: &mut Browser, city: &str) -> Result<()> {
    // sometimes the city is already preselected and the city picker modal never opens
    browser.wait(&format!(
        "body.includes('Cities') || body.trimStart().startsWith({}) || all('a[href*=\"/now-showing-booking/\"]').length > 0",
        quote(city)
    ))?;
    if browser.eval("body.includes('Cities')")? == true {
        browser.click(&format!(
            "all('*').filter(e => text(e) === {}).at(-1)",
            quote(city)
        ))?;
        pause(2200);
    }
    Ok(())
}

fn qfx_http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into()
}

fn fetch_api_json(path: &str) -> Result<Value> {
    let url = format!("{QFX_API_BASE}/{path}");
    let mut resp = qfx_http()
        .get(&url)
        .header("Origin", "https://www.qfxcinemas.com")
        .header("Referer", "https://www.qfxcinemas.com/")
        .call()
        .with_context(|| format!("QFX API request failed: {path}"))?;
    let val: Value = resp
        .body_mut()
        .read_json()
        .context("failed to parse QFX API JSON")?;
    Ok(val)
}

fn extract_records(val: &Value) -> Vec<Value> {
    let recs = &val["Records"];
    if let Some(arr) = recs["data"].as_array() {
        return arr.clone();
    }
    recs.as_array().cloned().unwrap_or_default()
}

fn parse_movie_record(rec: &Value, status: &str) -> Option<MovieEntry> {
    let title = rec["movie_title"]
        .as_str()
        .or_else(|| rec["alternate_movie_name_language"].as_str())?
        .trim();
    if title.is_empty() {
        return None;
    }

    let poster = rec["languageSpecificImages"]
        .as_array()
        .and_then(|imgs| imgs.first())
        .and_then(|img| img["artwork"].as_str())
        .filter(|s| s.starts_with("http"))
        .map(str::to_owned);

    let available_dates = rec["available_dates"]
        .as_str()
        .map(|s| {
            s.split(',')
                .map(|d| d.trim().to_owned())
                .filter(|d| !d.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let available_cinemas = rec["available_cinemas"]
        .as_str()
        .map(|s| {
            s.split(',')
                .filter_map(|entry| entry.split('|').next())
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect()
        })
        .unwrap_or_default();

    Some(MovieEntry {
        title: title.to_owned(),
        movie_id: rec["movie_id"].as_u64().map(|v| v as u32),
        status: status.to_owned(),
        poster,
        genre: rec["genre_name"].as_str().unwrap_or("").to_owned(),
        language: rec["lang_name"]
            .as_str()
            .or_else(|| rec["lang_names"].as_str())
            .unwrap_or("")
            .to_owned(),
        rating: rec["rating"].as_str().unwrap_or("").to_owned(),
        release_date: rec["original_release_date"]
            .as_str()
            .or_else(|| rec["mrrdr_release_date"].as_str())
            .unwrap_or("")
            .to_owned(),
        available_dates,
        available_cinemas,
    })
}

/// Look up an unreleased movie by title against QFX's now-showing API and return its movie_id
/// once tickets go live.
pub fn discover_movie_id(cfg: &Config) -> Result<Option<u32>> {
    let needle = cfg.movie.trim().to_lowercase();
    let val = fetch_api_json("now-showing-movies")?;
    for rec in extract_records(&val) {
        let Some(entry) = parse_movie_record(&rec, "now_showing") else {
            continue;
        };
        if entry.title.to_lowercase().contains(&needle)
            && let Some(id) = entry.movie_id
        {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

fn split_seat_label(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Some((row, num)) = trimmed.split_once('-') {
        return (
            row.to_ascii_uppercase(),
            format!("{}-{}", row.to_ascii_uppercase(), num),
        );
    }
    let split_at = trimmed
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (row, num) = trimmed.split_at(split_at);
    if row.is_empty() || num.is_empty() {
        (trimmed.to_ascii_uppercase(), trimmed.to_ascii_uppercase())
    } else {
        let r = row.to_ascii_uppercase();
        (r.clone(), format!("{r}-{num}"))
    }
}

pub fn parse_seat_map(layout: &Value) -> Result<Vec<SeatCell>> {
    let records = layout["Records"]
        .as_array()
        .context("missing Records array in seat layout")?;

    let mut seats = Vec::with_capacity(records.len());
    for rec in records {
        let raw_name = rec["sl_seat_name"].as_str().unwrap_or("").trim();
        if raw_name.is_empty() {
            continue;
        }
        let Some(row_num) = rec["sl_row_num"].as_u64() else {
            continue;
        };
        let Some(col_num) = rec["sl_col_num"].as_u64() else {
            continue;
        };

        let (row, label) = split_seat_label(raw_name);
        let status = if rec["is_booking_done"] == true {
            "booked"
        } else if rec["isVipReserved"] == true {
            "vip"
        } else if rec["covidBlocked"] == true {
            "blocked"
        } else if rec["srt_multi_select"] != "N" || rec["srt_seat_capacity"] != 1 {
            "multi"
        } else {
            "available"
        };

        let category = rec["sst_seat_type"]
            .as_str()
            .or_else(|| rec["srt_seat_type_name"].as_str())
            .or_else(|| rec["seat_type_name"].as_str())
            .unwrap_or("Standard")
            .to_owned();

        seats.push(SeatCell {
            name: raw_name.to_owned(),
            label,
            row,
            row_num,
            col_num,
            status: status.to_owned(),
            category,
            price: extract_price(rec),
        });
    }

    seats.sort_by_key(|s| (s.row_num, s.col_num));
    Ok(seats)
}

pub fn catalog() -> Result<CatalogData> {
    let mut movies = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    if let Ok(now_val) = fetch_api_json("now-showing-movies") {
        for rec in extract_records(&now_val) {
            if let Some(entry) = parse_movie_record(&rec, "now_showing") {
                if let Some(id) = entry.movie_id {
                    seen_ids.insert(id);
                }
                movies.push(entry);
            }
        }
    }

    if let Ok(soon_val) = fetch_api_json("coming-soon-movies?limit=1000&currentPage=1&rtk=true") {
        for rec in extract_records(&soon_val) {
            if let Some(entry) = parse_movie_record(&rec, "coming_soon") {
                if entry.movie_id.is_some_and(|id| seen_ids.contains(&id)) {
                    continue;
                }
                movies.push(entry);
            }
        }
    }

    let mut cinemas = Vec::new();
    if let Ok(cine_val) = fetch_api_json("cinemas") {
        for rec in extract_records(&cine_val) {
            let Some(name) = rec["cinema_name"].as_str() else {
                continue;
            };
            let Some(cinema_id) = rec["cinema_id"].as_u64() else {
                continue;
            };
            cinemas.push(CinemaEntry {
                name: name.trim().to_owned(),
                cinema_id: cinema_id as u32,
                city: rec["city_name"].as_str().unwrap_or("").trim().to_owned(),
                location: rec["cinema_location"]
                    .as_str()
                    .unwrap_or("")
                    .trim()
                    .to_owned(),
            });
        }
    }

    ensure!(
        !movies.is_empty() || !cinemas.is_empty(),
        "could not load catalog from QFX API"
    );

    Ok(CatalogData { movies, cinemas })
}

pub fn list_shows(browser: &mut Browser, cfg: &Config) -> Result<Vec<DateShows>> {
    ensure!(
        cfg.movie_id > 0,
        "cannot fetch live showtimes without a movie_id (movie may be unreleased)"
    );
    browser.go(&cfg.listing())?;
    ensure_city(browser, &cfg.city)?;

    let num_dates = open_listing(browser, cfg)?;
    if num_dates == 0 {
        return Ok(Vec::new());
    }

    let date_labels: Vec<String> =
        serde_json::from_value(browser.eval(&format!("{DATES}.map(text)"))?)?;

    let mut out = Vec::with_capacity(num_dates);
    for idx in 0..num_dates {
        let tab = format!("{DATES}[{idx}]");
        if browser.eval(&format!("{tab}.classList.contains('active')"))? != true {
            browser.click(&tab)?;
            pause(1500);
        }
        browser.wait("body.includes('Select Cinemas') && !body.includes('Loading...')")?;

        let cinemas_js = r#"(() => {
  const after = body.split('Select Cinemas')[1] || '';
  const block = after.split('Select Language')[0] || '';
  return block.split('\n').map(s => s.trim()).filter(s => s.length > 1 && !/^all$/i.test(s));
})()"#;
        let cinemas: Vec<String> =
            serde_json::from_value(browser.eval(cinemas_js)?).unwrap_or_default();

        let times = read_showtimes(browser, cfg, idx)?;
        let label = date_labels
            .get(idx)
            .cloned()
            .unwrap_or_else(|| format!("Day {}", idx + 1));

        out.push(DateShows {
            index: idx,
            label,
            cinemas,
            times,
        });
    }

    Ok(out)
}

pub fn fetch_seat_map(
    browser: &mut Browser,
    cfg: &Config,
    date_idx: usize,
    time_label: &str,
) -> Result<SeatMapData> {
    ensure!(
        cfg.movie_id > 0,
        "cannot fetch live seat map without a movie_id"
    );
    browser.go(&cfg.listing())?;
    ensure_city(browser, &cfg.city)?;

    let num_dates = open_listing(browser, cfg)?;
    ensure!(date_idx < num_dates, "date index out of range");

    let times = read_showtimes(browser, cfg, date_idx)?;
    ensure!(
        times.iter().any(|t| t == time_label),
        "showtime {time_label} not found at {}",
        cfg.cinema
    );

    let matching_slot = format!("{TIMES}.filter(e => text(e) === {})", quote(time_label));
    ensure!(
        browser.eval(&format!("{matching_slot}.length"))? == 1,
        "ambiguous showtime button for {time_label}"
    );
    browser.click(&format!("{matching_slot}[0]"))?;
    browser.wait("all('.seat_plan img').length > 0")?;

    let body = browser.text()?;
    let date_re = Regex::new(r"[A-Z][a-z]{2} [0-9]{1,2}, [0-9]{4}")?;
    let date = date_re
        .find(&body)
        .map(|m| m.as_str().to_owned())
        .unwrap_or_default();

    let (schedule_id, layout) = browser.layout()?;
    let seats = parse_seat_map(&layout)?;

    Ok(SeatMapData {
        schedule_id,
        date,
        time: time_label.to_owned(),
        cinema: cfg.cinema.clone(),
        movie: cfg.movie.clone(),
        seats,
    })
}

fn pick_earliest_time(times: &[String]) -> Result<Option<(String, NaiveTime)>> {
    let mut best: Option<(String, NaiveTime)> = None;
    for label in times {
        let time = NaiveTime::parse_from_str(label, "%I:%M %p")?;
        if best.as_ref().is_none_or(|(_, t)| time < *t) {
            best = Some((label.clone(), time));
        }
    }
    Ok(best)
}

pub fn scan(browser: &mut Browser, cfg: &Config, only_id: Option<&str>) -> Result<Option<Show>> {
    let mut resolved = cfg.clone();
    if resolved.movie_id == 0 && resolved.watch_unreleased {
        let Some(found_id) = discover_movie_id(&resolved)? else {
            println!("QFX: {} not released for booking yet", resolved.movie);
            return Ok(None);
        };
        println!(
            "QFX: {} bookings opened! (movie_id={found_id})",
            resolved.movie
        );
        if resolved.notify.on_release {
            let _ = crate::notify::send(
                &resolved,
                &format!(
                    "{} bookings just opened on QFX! (movie_id={found_id})",
                    resolved.movie
                ),
                None,
            );
        }
        resolved.movie_id = found_id;
    }

    let cfg = &resolved;
    let wanted_seats = cfg.target_seats();
    browser.go(&cfg.listing())?;
    ensure_city(browser, &cfg.city)?;

    let num_dates = open_listing(browser, cfg)?;
    println!("QFX: {num_dates} dates for {}", cfg.movie);

    let date_re = Regex::new(r"[A-Z][a-z]{2} [0-9]{1,2}, [0-9]{4}")?;

    for idx in 0..num_dates {
        if idx > 0 {
            open_listing(browser, cfg)?;
        }
        let times = read_showtimes(browser, cfg, idx)?;
        if times.is_empty() {
            continue;
        }

        // In First Day First Show mode, only consider the earliest showtime on the first
        // available day at this cinema (ignoring start/end window).
        let candidates: Vec<(String, NaiveTime)> = if cfg.first_day_first_show {
            match pick_earliest_time(&times)? {
                Some(first) => vec![first],
                None => continue,
            }
        } else {
            let mut list = Vec::new();
            for label in &times {
                let time = NaiveTime::parse_from_str(label, "%I:%M %p")?;
                if cfg.allows(time) && times.iter().filter(|s| *s == label).count() == 1 {
                    list.push((label.clone(), time));
                }
            }
            list
        };

        let mut opened_map = false;

        for (label, time) in &candidates {
            if times.iter().filter(|s| *s == label).count() != 1 {
                continue;
            }

            if opened_map {
                open_listing(browser, cfg)?;
                read_showtimes(browser, cfg, idx)?;
            }

            let matching_slot = format!("{TIMES}.filter(e => text(e) === {})", quote(label));
            ensure!(
                browser.eval(&format!("{matching_slot}.length"))? == 1,
                "ambiguous showtime button for {label}"
            );
            browser.click(&format!("{matching_slot}[0]"))?;
            opened_map = true;

            browser.wait("all('.seat_plan img').length > 0")?;
            let body = browser.text()?;
            let date_str = date_re
                .find(&body)
                .context("could not find show date on seat map")?
                .as_str();
            let date = NaiveDate::parse_from_str(date_str, "%b %e, %Y")?;

            ensure!(
                body.contains(label) && body.contains(&cfg.movie),
                "show details changed after opening seat map"
            );
            if !cfg.first_day_first_show && !cfg.date_ok(date) {
                continue;
            }

            let (schedule_id, layout) = browser.layout()?;
            if only_id.is_some_and(|want| want != schedule_id) {
                continue;
            }

            let mut matched = Vec::with_capacity(wanted_seats.len());
            let mut prices = Vec::with_capacity(wanted_seats.len());
            for seat_code in &wanted_seats {
                if let Some((element, price)) =
                    find_available_seat(&layout, seat_code, cfg.max_price)?
                    && browser.eval(&format!("!!{element}"))? == true
                {
                    matched.push((seat_code.clone(), element));
                    if let Some(p) = price {
                        prices.push(p);
                    }
                } else {
                    matched.clear();
                    break;
                }
            }

            if matched.len() == wanted_seats.len() {
                let price_note = if prices.is_empty() {
                    String::new()
                } else {
                    format!(", NPR {}", prices.iter().sum::<u32>())
                };
                println!(
                    "QFX: {} {} {} {} available ({schedule_id}{price_note})",
                    cfg.cinema,
                    date,
                    time,
                    wanted_seats.join(", ")
                );
                return Ok(Some(Show {
                    id: schedule_id,
                    date,
                    time: *time,
                    elements: matched,
                }));
            }
        }

        // First day had shows at this cinema; don't spill into day 2 when FDFS is enabled.
        if cfg.first_day_first_show {
            break;
        }
    }

    Ok(None)
}

#[test]
fn reversed_row() {
    let mut layout = serde_json::json!({
        "Records": [{
            "sl_seat_name": "J8",
            "sl_col_num": 7,
            "sl_row_num": 10,
            "srt_online_image_url": "free.png",
            "srt_multi_select": "N",
            "srt_seat_capacity": 1,
            "is_booking_done": false,
            "isVipReserved": false,
            "covidBlocked": false
        }]
    });

    let (js, price) = find_available_seat(&layout, "J-8", None).unwrap().unwrap();
    assert!(js.contains("cells[7 - 1]"));
    assert_eq!(price, None);

    layout["Records"][0]["seat_price"] = 650.into();
    assert!(
        find_available_seat(&layout, "J-8", Some(600))
            .unwrap()
            .is_none()
    );
    let (_, found_price) = find_available_seat(&layout, "J-8", Some(650))
        .unwrap()
        .unwrap();
    assert_eq!(found_price, Some(650));

    layout["Records"][0]["is_booking_done"] = true.into();
    assert!(find_available_seat(&layout, "J-8", None).unwrap().is_none());
}

#[test]
fn parse_seat_map_statuses() {
    let layout = serde_json::json!({
        "Records": [
            {
                "sl_seat_name": "J8",
                "sl_col_num": 7,
                "sl_row_num": 10,
                "srt_multi_select": "N",
                "srt_seat_capacity": 1,
                "is_booking_done": false,
                "isVipReserved": false,
                "covidBlocked": false,
                "sst_seat_type": "PREMIUM",
                "seat_price": 1200
            },
            {
                "sl_seat_name": "J9",
                "sl_col_num": 8,
                "sl_row_num": 10,
                "srt_multi_select": "N",
                "srt_seat_capacity": 1,
                "is_booking_done": true,
                "isVipReserved": false,
                "covidBlocked": false
            },
            {
                "sl_seat_name": "K1",
                "sl_col_num": 1,
                "sl_row_num": 11,
                "srt_multi_select": "N",
                "srt_seat_capacity": 1,
                "is_booking_done": false,
                "isVipReserved": true,
                "covidBlocked": false
            }
        ]
    });

    let seats = parse_seat_map(&layout).unwrap();
    assert_eq!(seats.len(), 3);
    assert_eq!(seats[0].label, "J-8");
    assert_eq!(seats[0].status, "available");
    assert_eq!(seats[0].category, "PREMIUM");
    assert_eq!(seats[0].price, Some(1200));
    assert_eq!(seats[1].label, "J-9");
    assert_eq!(seats[1].status, "booked");
    assert_eq!(seats[2].label, "K-1");
    assert_eq!(seats[2].status, "vip");
}

#[test]
fn fdfs_picks_earliest_showtime() {
    let times = vec![
        "06:00 PM".to_owned(),
        "09:15 AM".to_owned(),
        "12:30 PM".to_owned(),
        "08:30 AM".to_owned(),
    ];
    let (label, t) = pick_earliest_time(&times).unwrap().unwrap();
    assert_eq!(label, "08:30 AM");
    assert_eq!(t, NaiveTime::from_hms_opt(8, 30, 0).unwrap());
}
