use crate::browser::{Browser, quote};
use crate::config::Config;
use crate::qfx::Show;
use anyhow::{Result, ensure};
use regex::Regex;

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

pub fn begin(browser: &mut Browser, cfg: &Config, show: &Show) -> Result<String> {
    ensure!(
        browser.url()? == cfg.listing() && cfg.accept_terms,
        "must be on the QFX booking page with accept_terms enabled"
    );
    to_payment(browser, cfg, show)?;
    browser.url()
}

fn to_payment(browser: &mut Browser, cfg: &Config, show: &Show) -> Result<()> {
    browser.click(&show.element)?;

    // yes, QFX actually spells the CSS class "selected_saet_name"
    browser.wait(&format!(
        "all('.selected_saet_name').map(text).filter(Boolean).join() === {}",
        quote(&cfg.seat)
    ))?;

    browser.click("all('button').filter(e => /^buy now$/i.test(text(e))).at(-1)")?;
    browser.wait("body.toLowerCase().includes('i agree to the terms and conditions')")?;

    let summary = browser.text()?;
    ensure!(
        summary.contains(&cfg.seat.replace('-', "")) && summary.contains(&cfg.movie),
        "seat summary didn't match expected seat/movie"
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
