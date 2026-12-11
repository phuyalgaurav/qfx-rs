use crate::browser::{Browser, quote};
use crate::config::Config;
use crate::qfx::Show;
use anyhow::{Result, ensure};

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
