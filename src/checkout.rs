use crate::browser::{Browser, pause, quote};
use crate::config::Config;
use crate::notify;
use crate::qfx::Show;
use crate::state::State;
use anyhow::{Result, bail, ensure};
use regex::Regex;
use std::time::Instant;

#[derive(Debug, PartialEq)]
pub enum Status {
    Paid,
    Expired,
    Active(u32),
    Unknown,
}

pub fn status(body: &str) -> Status {
    let lower = body.to_lowercase();

    let paid_markers = [
        "payment successful",
        "booking confirmed",
        "booking is confirmed",
        "ticket purchase successful",
    ];
    if paid_markers.iter().any(|s| lower.contains(s)) {
        return Status::Paid;
    }

    let pending_markers = [
        "payment pending",
        "payment in progress",
        "payment processing",
    ];
    if pending_markers.iter().any(|s| lower.contains(s)) {
        return Status::Unknown;
    }

    let expired_markers = [
        "session has expired",
        "session expired",
        "booking expired",
        "time is up",
        "time's up",
    ];
    if expired_markers.iter().any(|s| lower.contains(s)) {
        return Status::Expired;
    }

    let timer_re = Regex::new(
        r"(?:time remaining|time left|expires in|remaining time)\s*:?\s*(\d{1,2})\s*:\s*([0-5]\d)\b",
    )
    .unwrap();

    if let Some(cap) = timer_re.captures(&lower) {
        // ignore clock times like "Time left 06:00 PM"
        let tail = lower[cap.get(0).unwrap().end()..].trim_start();
        if !tail.starts_with("pm") && !tail.starts_with("am") {
            let mins: u32 = cap[1].parse().unwrap();
            let secs: u32 = cap[2].parse().unwrap();
            return Status::Active(mins * 60 + secs);
        }
    }

    Status::Unknown
}

fn is_payment_url(url: &str) -> bool {
    Regex::new(r"^https://(?:www\.)?qfxcinemas\.com/payment/\d+/\d+/?$")
        .unwrap()
        .is_match(url)
}

fn validate(body: &str, url: &str, cfg: &Config, show: &Show) -> Result<u32> {
    let targets = cfg.target_seats();
    let count = targets.len();
    let count_re = Regex::new(&format!(r"(?i)\(x{count}\s+seats?\)"))?;
    let all_seats_present = targets.iter().all(|s| {
        let compact = s.replace('-', "");
        Regex::new(&format!(r"(?i)\b{compact}\b"))
            .map(|re| re.is_match(body))
            .unwrap_or(false)
    });

    let date_padded = show.date.format("%b %d, %Y").to_string();
    let date_unpadded = show.date.format("%b %-d, %Y").to_string();
    let show_time = show.time.format("%I:%M %p").to_string();

    ensure!(
        is_payment_url(url)
            && body.contains(&cfg.movie)
            && body.to_lowercase().contains(&cfg.cinema.to_lowercase())
            && (body.contains(&date_padded) || body.contains(&date_unpadded))
            && body.contains(&show_time)
            && count_re.is_match(body)
            && all_seats_present
            && body.contains("Guest Checkout")
            && body.contains("Sign In"),
        "checkout page did not match expected show/seat"
    );

    match status(body) {
        Status::Active(secs) if secs > 0 => Ok(secs),
        _ => bail!("checkout page has no active countdown timer"),
    }
}

pub fn begin(browser: &mut Browser, cfg: &Config, show: &Show) -> Result<String> {
    ensure!(
        browser.url()? == cfg.listing() && cfg.accept_terms,
        "must be on the QFX booking page with accept_terms enabled"
    );
    to_payment(browser, cfg, show)?;
    let url = browser.url()?;
    validate(&browser.text()?, &url, cfg, show)?;
    Ok(url)
}

fn to_payment(browser: &mut Browser, cfg: &Config, show: &Show) -> Result<()> {
    let targets = cfg.target_seats();
    ensure!(
        show.elements.len() == targets.len() && !show.elements.is_empty(),
        "seat elements did not match target seat count"
    );

    for (seat_label, element) in &show.elements {
        browser.click(element)?;
        // yes, QFX actually spells the CSS class "selected_saet_name"
        browser.wait(&format!(
            "all('.selected_saet_name').map(text).filter(Boolean).some(t => t.toUpperCase().includes({}))",
            quote(seat_label)
        ))?;
    }

    browser.click("all('button').filter(e => /^buy now$/i.test(text(e))).at(-1)")?;
    browser.wait("body.toLowerCase().includes('i agree to the terms and conditions')")?;

    let summary = browser.text()?;
    let all_in_summary = targets
        .iter()
        .all(|s| summary.contains(&s.replace('-', "")) || summary.contains(s));
    ensure!(
        all_in_summary && summary.contains(&cfg.movie),
        "seat summary didn't match expected seats/movie"
    );

    if browser.eval("all('input[type=checkbox]').length === 1")? == true {
        if browser.eval("all('input[type=checkbox]')[0].checked")? == false {
            browser.click("all('input[type=checkbox]')[0]")?;
        }
    } else {
        browser.click("exact('I agree to the terms and conditions')")?;
    }

    browser.click("all('button').find(e => text(e) === 'Confirm' && !e.disabled)")?;
    browser.wait("['/fnb/', '/payment/'].some(p => location.pathname.startsWith(p))")?;

    // skip the snacks/F&B upsell step when it shows up
    if browser.eval("location.pathname.startsWith('/fnb/')")? == true {
        browser.click("all('button').find(e => /^skip to checkout/i.test(text(e)))")?;
    }

    browser.wait(
        "location.pathname.startsWith('/payment/') && body.includes('Guest Checkout') && body.includes('Time Remaining')",
    )?;
    Ok(())
}

pub fn monitor(browser: &mut Browser, cfg: &Config, url: &str) -> Result<Status> {
    let started = Instant::now();
    let max_wait = cfg.retry_window_secs.max(900);
    let mut thresholds = cfg.warnings.clone();

    while started.elapsed().as_secs() <= max_wait {
        pause(1500);
        if browser.url()? != url {
            return Ok(Status::Unknown);
        }

        let current = status(&browser.text()?);
        match current {
            Status::Active(remaining) => {
                if thresholds.iter().any(|&t| remaining <= t) {
                    // drop any thresholds we've already crossed so we don't spam the same warning
                    thresholds.retain(|&t| t < remaining);
                    if cfg.notify.on_warnings {
                        let seats_label = cfg.target_seats().join(", ");
                        let note = format!("{} - {} - {remaining}s left", cfg.movie, seats_label);
                        if let Err(err) = notify::send(cfg, &note, None) {
                            eprintln!("{err}");
                        }
                    }
                }
            }
            Status::Paid | Status::Expired => return Ok(current),
            Status::Unknown => {}
        }
    }

    Ok(Status::Unknown)
}

pub fn announce(cfg: &Config, state: &State, show: &Show, url: &str) -> Result<()> {
    state.store("checkout.url", url)?;
    let seats_label = cfg.target_seats().join(", ");
    let msg = format!(
        "{} | {} | {} {} NPT | {} - payment required",
        cfg.movie, cfg.cinema, show.date, show.time, seats_label
    );

    if !cfg.headless {
        println!("Continue payment in Chrome.");
    } else if cfg.desktop && cfg!(target_os = "macos") {
        let _ = std::process::Command::new("open").arg(url).status();
    }

    if cfg.notify.on_checkout {
        notify::send(cfg, &msg, Some(url))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer() {
        let cases = [
            ("Time Remaining: 08:03", Status::Active(483)),
            ("Time left 06:00 PM", Status::Unknown),
            ("Your session has expired Try again", Status::Expired),
            ("Booking confirmed", Status::Paid),
            ("Expired", Status::Unknown),
        ];
        for (text, want) in cases {
            assert_eq!(status(text), want);
        }
    }

    #[test]
    fn validate_checkout() {
        let cfg = crate::config::example();
        let show = Show {
            id: "1".into(),
            date: "2026-12-18".parse().unwrap(),
            time: "18:00:00".parse().unwrap(),
            elements: Vec::new(),
        };

        let body = "Avengers: Doomsday Dec 18, 2026 06:00 PM Labim Mall (x1 Seats) Platinum J8 Guest Checkout Sign In Time Remaining: 07:45";
        let url = "https://www.qfxcinemas.com/payment/123/2";
        assert_eq!(validate(body, url, &cfg, &show).unwrap(), 465);

        for bad_body in [
            body.replace("J8", "J80"),
            body.replace("Labim", "Other"),
            body.replace("07:45", "00:00"),
            format!("{body} Your session has expired"),
        ] {
            assert!(validate(&bad_body, url, &cfg, &show).is_err());
        }

        assert!(validate(body, "https://example.org/payment/123/2", &cfg, &show).is_err());
    }

    #[test]
    fn validate_multi_seat_checkout() {
        let mut cfg = crate::config::example();
        cfg.seats = vec!["J-8".into(), "J-9".into()];
        let show = Show {
            id: "1".into(),
            date: "2026-12-18".parse().unwrap(),
            time: "18:00:00".parse().unwrap(),
            elements: Vec::new(),
        };

        let body = "Avengers: Doomsday Dec 18, 2026 06:00 PM Labim Mall (x2 Seats) Platinum J8, J9 Guest Checkout Sign In Time Remaining: 06:10";
        let url = "https://www.qfxcinemas.com/payment/123/2";
        assert_eq!(validate(body, url, &cfg, &show).unwrap(), 370);
        assert!(validate(&body.replace("J9", "J10"), url, &cfg, &show).is_err());
        assert!(validate(&body.replace("x2", "x1"), url, &cfg, &show).is_err());
    }
}

#[test]
#[ignore = "requires local Chrome"]
fn guest_flow_in_chrome() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}/", listener.local_addr().unwrap());

    let fixture = std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = [0; 4096];
        conn.read_exact(&mut buf[..4]).unwrap();

        let html = r#"<!doctype html><link rel="icon" href="data:,">
Avengers: Doomsday
<button id="seat" onclick="chosen.textContent='J-8'">8</button>
<p class="selected_saet_name" id="chosen"></p>
<button onclick="summary.hidden=false">Buy Now</button>
<div id="summary" hidden>J8
  <label><input type="checkbox" onchange="go.disabled=!this.checked">I agree to the terms and conditions</label>
  <button id="go" disabled onclick="history.pushState({},'','/fnb/1');skip.hidden=false">Confirm</button>
</div>
<button hidden id="skip" onclick="history.pushState({},'','/payment/123/2');pay.hidden=false">Skip to checkout ?</button>
<div id="pay" hidden>Labim Mall Dec 18, 2026 06:00 PM (x1 Seats) Platinum J8 Guest Checkout Sign In Time Remaining: 04:21</div>"#;

        let _ = conn.read(&mut buf).unwrap();
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        )
        .unwrap();
    });

    let mut cfg = crate::config::example();
    cfg.timeout_secs = 7;

    let mut browser = Browser::start(&cfg).unwrap();
    browser.go(&addr).unwrap();

    let show = Show {
        id: "1".into(),
        date: "2026-12-18".parse().unwrap(),
        time: "18:00:00".parse().unwrap(),
        elements: vec![("J-8".into(), "document.querySelector('#seat')".into())],
    };

    to_payment(&mut browser, &cfg, &show).unwrap();
    fixture.join().unwrap();

    let secs = validate(
        &browser.text().unwrap(),
        "https://www.qfxcinemas.com/payment/123/2",
        &cfg,
        &show,
    )
    .unwrap();
    assert_eq!(secs, 261);
}
