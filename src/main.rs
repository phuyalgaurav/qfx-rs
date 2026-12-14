mod browser;
mod checkout;
mod config;
mod khalti;
mod notify;
mod qfx;
mod state;
mod ui;

use anyhow::{Result, bail, ensure};
use browser::Browser;
use clap::{Parser, ValueEnum};
use config::{Config, Mode};
use state::State;
use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

#[derive(ValueEnum, Clone, Copy, PartialEq)]
enum Action {
    /// Validate config without launching Chrome
    Validate,
    /// Check Chrome startup and Discord webhook reachability without posting
    Doctor,
    /// Read live availability without clicking seats or writing state
    Check,
    /// Run one pass and monitor any new checkout
    Once,
    /// Keep polling on the configured interval
    Watch,
    /// Print the last saved checkout URL (may be expired)
    Link,
    /// Launch local web GUI for picking movie, showtime, seat and watcher settings
    Ui,
}

#[derive(ValueEnum, Clone, Copy, PartialEq)]
enum Source {
    Both,
    Qfx,
    Khalti,
}

#[derive(Parser)]
#[command(version, about = "Watch a specific seat at a Nepal cinema")]
struct Args {
    #[arg(value_enum)]
    action: Action,

    #[arg(short, long, default_value = "config.toml")]
    config: PathBuf,

    #[arg(long, value_enum, default_value = "both")]
    source: Source,

    #[arg(long, default_value = ".state")]
    state: PathBuf,

    /// Port for the local web GUI (`seatwatch ui`)
    #[arg(long, default_value_t = 8787)]
    port: u16,

    /// Don't auto-open the browser when starting `seatwatch ui`
    #[arg(long)]
    no_open: bool,
}

fn run_qfx(cfg: &Config, state: &State, read_only: bool) -> Result<()> {
    if !read_only && (state.seen("attempt-1") || state.seen("qfx-alert")) {
        return Ok(());
    }

    let mut browser = Browser::start(cfg)?;
    let Some(mut show) = qfx::scan(&mut browser, cfg, None)? else {
        println!("No matching QFX seat");
        return Ok(());
    };

    if read_only {
        return Ok(());
    }

    if cfg.mode == Mode::Alert {
        let seats_label = cfg.target_seats().join(", ");
        let msg = format!(
            "{} | {} | {} {} | {} available (no hold). <{}>",
            cfg.movie,
            cfg.cinema,
            show.date,
            show.time,
            seats_label,
            cfg.listing()
        );
        notify::send(cfg, &msg, None)?;
        return state.store("qfx-alert", &show.id);
    }

    let mut last_url = String::new();
    for attempt_num in 1..=cfg.max_attempts {
        state.claim(attempt_num, cfg.max_attempts, &show.id)?;
        let started = Instant::now();
        let url = checkout::begin(&mut browser, cfg, &show)?;
        ensure!(last_url != url, "checkout URL did not change on retry");

        checkout::announce(cfg, state, &show, &url)?;
        let status = checkout::monitor(&mut browser, cfg, &url)?;
        println!("Attempt {attempt_num}: {status:?}");

        // only retry when the hold explicitly expires and we have attempts left
        if status != checkout::Status::Expired || attempt_num == cfg.max_attempts {
            break;
        }

        let cooldown = Duration::from_secs(cfg.retry_after_secs);
        sleep(cooldown.saturating_sub(started.elapsed()));

        // only re-enter checkout for the exact same show after confirming availability in a fresh browser
        let window = Duration::from_secs(cfg.retry_window_secs);
        loop {
            if started.elapsed() > window {
                return Ok(());
            }

            let mut probe = Browser::start(cfg)?;
            if let Some(next_show) = qfx::scan(&mut probe, cfg, Some(&show.id))? {
                ensure!(
                    next_show.date == show.date && next_show.time == show.time,
                    "screening date/time changed"
                );
                if started.elapsed() > window
                    || browser.url()? != url
                    || checkout::status(&browser.text()?) != checkout::Status::Expired
                {
                    return Ok(());
                }

                browser = probe;
                show = next_show;
                last_url = url;
                break;
            }

            drop(probe);
            let remaining = window.saturating_sub(started.elapsed());
            sleep(Duration::from_secs(60).min(remaining));
        }
    }

    Ok(())
}

fn run_khalti(cfg: &Config, state: &State, read_only: bool) -> Result<()> {
    if !read_only
        && (state.seen("khalti-alert") || state.seen("attempt-1") || state.seen("qfx-alert"))
    {
        return Ok(());
    }

    if let Some(msg) = khalti::scan(cfg)? {
        if read_only {
            println!("{msg}");
        } else {
            notify::send(cfg, &msg, None)?;
            state.store("khalti-alert", "sent")?;
        }
    }

    Ok(())
}

fn run_pass(args: &Args, cfg: &Config, state: &State) -> Result<()> {
    let read_only = args.action == Action::Check;
    let mut had_error = false;

    type SourceFn = fn(&Config, &State, bool) -> Result<()>;
    let sources: [(&str, SourceFn); 2] = [("qfx", run_qfx), ("khalti", run_khalti)];

    for (name, runner) in sources {
        if (name == "qfx" && args.source == Source::Khalti)
            || (name == "khalti" && args.source == Source::Qfx)
        {
            continue;
        }
        if let Err(err) = runner(cfg, state, read_only) {
            had_error = true;
            eprintln!("{name}: {err:#}");
        }
    }

    if had_error {
        bail!("one or more sources failed");
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.action == Action::Ui {
        let src = match args.source {
            Source::Both => "both",
            Source::Qfx => "qfx",
            Source::Khalti => "khalti",
        };
        return ui::serve(args.config, args.state, src, args.port, !args.no_open);
    }

    let cfg = Config::load(&args.config)?;
    let campaign_dir = args.state.join(&cfg.campaign);

    match args.action {
        Action::Ui => unreachable!(),
        Action::Link => {
            println!("{}", fs::read_to_string(campaign_dir.join("checkout.url"))?);
            return Ok(());
        }
        Action::Doctor => {
            let mut browser = Browser::start(&cfg)?;
            ensure!(browser.eval("1 + 1")? == 2, "Chrome eval check failed");
            println!("Chrome OK");
            return notify::verify(&cfg);
        }
        Action::Validate => {
            println!(
                "Config OK | Discord configured: {}",
                notify::hook(&cfg)?.is_some()
            );
            return Ok(());
        }
        Action::Check => {
            return run_pass(&args, &cfg, &State(campaign_dir));
        }
        Action::Once | Action::Watch => {}
    }

    // verify webhook syntax before entering the loop
    notify::hook(&cfg)?;

    let state = State::new(&args.state, &cfg.campaign)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(state.0.join("running.lock"))?;
    lock.try_lock()?;

    loop {
        // reload config every pass so interval/time tweaks take effect without restarting
        let current = Config::load(&args.config)?;
        ensure!(
            current.campaign == cfg.campaign,
            "campaign changed; restart the watcher"
        );

        println!("{} | {}", chrono::Utc::now(), current.movie);
        let res = run_pass(&args, &current, &state);
        if args.action == Action::Once {
            return res;
        }
        if let Err(err) = res {
            eprintln!("{err}");
        }
        sleep(Duration::from_secs(current.interval_secs));
    }
}
