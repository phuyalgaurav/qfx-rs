use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use anyhow::{Context, Result, ensure};
use chrono::{NaiveDate, NaiveTime};
use regex::Regex;
use serde::Serialize;
use serde_json::Value;

const DATES: &str = "all('article.booking_date_n_day')";
const TIMES: &str = "all('.show-time-flow')";

#[derive(Debug, Clone, Serialize)]
pub struct MovieEntry {
    pub title: String,
    pub movie_id: Option<u32>,
    pub city_id: Option<u32>,
    pub status: String,
    pub poster: Option<String>,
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
    pub element: String,
}

fn find_available_seat(layout: &Value, seat: &str) -> Result<Option<String>> {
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

    Ok(Some(format!(
        r#"(() => {{
  const rows = all('.seat_plan .seat_cell span').filter(e => text(e) === {row_label});
  if (rows.length !== 1) return null;
  const cells = rows[0].closest('tr').querySelector('table').rows[0].cells;
  const img = cells[{col} - 1]?.querySelector('img');
  return cells.length === {row_width} && img && getComputedStyle(img).cursor === 'pointer' && img.src.endsWith({icon}) ? img : null;
}})()"#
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

/// Look up an unreleased movie by title on the QFX homepage and return its booking movie_id
/// once tickets go live.
pub fn discover_movie_id(browser: &mut Browser, cfg: &Config) -> Result<Option<u32>> {
    browser.go("https://www.qfxcinemas.com/")?;
    ensure_city(browser, &cfg.city)?;
    pause(1200);

    let title_needle = quote(&cfg.movie.trim().to_lowercase());
    let js = format!(
        r#"(() => {{
  const want = {title_needle};
  const links = all('a[href*="/now-showing-booking/"]');
  for (const a of links) {{
    const card = a.closest('article, .movie-card, .card, li, div');
    const txt = (text(a) + ' ' + (card ? text(card) : '')).toLowerCase();
    if (txt.includes(want)) {{
      const m = a.getAttribute('href')?.match(/\/now-showing-booking\/(\d+)\//);
      if (m) return Number(m[1]);
    }}
  }}
  return null;
}})()"#
    );

    Ok(browser.eval(&js)?.as_u64().map(|id| id as u32))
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

        let category = rec["srt_seat_type_name"]
            .as_str()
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
        });
    }

    seats.sort_by_key(|s| (s.row_num, s.col_num));
    Ok(seats)
}

pub fn catalog(browser: &mut Browser, city: &str) -> Result<Vec<MovieEntry>> {
    browser.go("https://www.qfxcinemas.com/")?;
    ensure_city(browser, city)?;
    pause(1500);

    let js = r#"(() => {
  const seen = new Set();
  const out = [];

  const cleanTitle = (el) => {
    const heading = el.querySelector('h1,h2,h3,h4,h5,h6,.movie-name,.title,p');
    const raw = text(heading || el);
    return raw.replace(/\b(buy tickets?|book now|now showing|coming soon|next change|trailer)\b/gi, '').trim();
  };

  for (const a of all('a[href*="/now-showing-booking/"]')) {
    const href = a.getAttribute('href') || '';
    const m = href.match(/\/now-showing-booking\/(\d+)\/(\d+)/);
    if (!m) continue;
    const movieId = Number(m[1]);
    const cityId = Number(m[2]);
    const card = a.closest('article, .movie-card, .card, li, .slick-slide, div') || a;
    const title = cleanTitle(card) || text(a);
    const key = 'now:' + movieId;
    if (!title || seen.has(key)) continue;
    seen.add(key);
    const img = card.querySelector('img');
    out.push({
      title,
      movie_id: movieId,
      city_id: cityId,
      status: 'now_showing',
      poster: img?.src || null,
    });
  }

  for (const a of all('a[href*="/coming-soon"], a[href*="/next-change"], a[href*="/movie-detail"]')) {
    const card = a.closest('article, .movie-card, .card, li, .slick-slide, div') || a;
    const title = cleanTitle(card) || text(a);
    const key = 'soon:' + title.toLowerCase();
    if (!title || title.length < 2 || seen.has(key)) continue;
    seen.add(key);
    const img = card.querySelector('img');
    out.push({
      title,
      movie_id: null,
      city_id: null,
      status: 'coming_soon',
      poster: img?.src || null,
    });
  }

  return out;
})()"#;

    let raw = browser.eval(js)?;
    let arr = raw.as_array().cloned().unwrap_or_default();
    let mut entries = Vec::new();
    for item in arr {
        let Some(title) = item["title"].as_str() else {
            continue;
        };
        entries.push(MovieEntry {
            title: title.to_owned(),
            movie_id: item["movie_id"].as_u64().map(|v| v as u32),
            city_id: item["city_id"].as_u64().map(|v| v as u32),
            status: item["status"].as_str().unwrap_or("now_showing").to_owned(),
            poster: item["poster"].as_str().map(str::to_owned),
        });
    }
    Ok(entries)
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

pub fn scan(browser: &mut Browser, cfg: &Config, only_id: Option<&str>) -> Result<Option<Show>> {
    let mut resolved = cfg.clone();
    if resolved.movie_id == 0 && resolved.watch_unreleased {
        let Some(found_id) = discover_movie_id(browser, &resolved)? else {
            println!("QFX: {} not released for booking yet", resolved.movie);
            return Ok(None);
        };
        println!(
            "QFX: {} bookings opened! (movie_id={found_id})",
            resolved.movie
        );
        resolved.movie_id = found_id;
    }

    let cfg = &resolved;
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
        let mut opened_map = false;

        for label in &times {
            let time = NaiveTime::parse_from_str(label, "%I:%M %p")?;
            if !cfg.allows(time) || times.iter().filter(|s| *s == label).count() != 1 {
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
            if !cfg.date_ok(date) {
                continue;
            }

            let (schedule_id, layout) = browser.layout()?;
            if only_id.is_some_and(|want| want != schedule_id) {
                continue;
            }

            if let Some(element) = find_available_seat(&layout, &cfg.seat)?
                && browser.eval(&format!("!!{element}"))? == true
            {
                println!(
                    "QFX: {} {} {} {} available ({schedule_id})",
                    cfg.cinema, date, time, cfg.seat
                );
                return Ok(Some(Show {
                    id: schedule_id,
                    date,
                    time,
                    element,
                }));
            }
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

    let js = find_available_seat(&layout, "J-8").unwrap().unwrap();
    assert!(js.contains("cells[7 - 1]"));

    layout["Records"][0]["is_booking_done"] = true.into();
    assert!(find_available_seat(&layout, "J-8").unwrap().is_none());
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
                "srt_seat_type_name": "Platinum"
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
    assert_eq!(seats[0].category, "Platinum");
    assert_eq!(seats[1].label, "J-9");
    assert_eq!(seats[1].status, "booked");
    assert_eq!(seats[2].label, "K-1");
    assert_eq!(seats[2].status, "vip");
}
