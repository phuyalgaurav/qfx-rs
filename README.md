# seatwatch

Small rust tool I wrote because I got tired of manually refreshing QFX Cinemas (and Khalti) waiting for a specific seat at Labim Mall to open up.

It launches local Chrome with a temp profile and talks to it directly over CDP (no playwright / chromedriver / node). When the seat you want shows up in your time window, it can either ping you on macOS/Discord or walk through QFX's guest checkout and drop the payment link so you can pay yourself. It never touches payment details.

Mostly written for macOS (desktop notifications + launchd script), though the core CLI should work on Linux too if you pass `chrome = "/path/to/chrome"` in config.

## build & run

Needs Rust and desktop Chrome.

```sh
git clone https://github.com/phuyalgaurav/seatwatch.git
cd seatwatch
cargo build --locked --release
cp example.toml config.toml
```

Edit `config.toml` for whatever movie/show you're actually watching (the defaults in `example.toml` are just a sample in alert mode), then test it:

```sh
./target/release/seatwatch validate
./target/release/seatwatch doctor
./target/release/seatwatch check
```

Subcommands:

- `validate`: checks `config.toml` and webhook URL offline
- `doctor`: launches Chrome and pings the Discord webhook endpoint without posting
- `check`: read-only scan of QFX / Khalti, doesn't click seats or write state
- `once`: runs one pass (stays running to watch the countdown if checkout triggers)
- `watch`: loops every `interval_secs`
- `ui`: opens a local web UI (`http://127.0.0.1:8787`, `--port` to change, `--no-open` to skip auto-opening) to pick a movie (including unreleased ones), browse available showtimes, click a seat on the map, and start/stop the watcher
- `link`: prints the last saved checkout URL from `.state/<campaign>/checkout.url`

You can pass `--config PATH`, `--state DIR`, or `--source both|qfx|khalti` to any command, e.g. `./target/release/seatwatch check --source qfx`.

## config notes

Look at [example.toml](example.toml) for all fields. Keep `[khalti]` at the bottom if you use it, or delete that section completely to only check QFX.

- `movie_id` and `city_id`: grab them from QFX's booking URL, e.g. `/now-showing-booking/723/1/` -> `723` and `1`. Make sure `movie`, `city`, and `cinema` match the text shown on the page. If the movie isn't out yet, set `movie_id = 0` and `watch_unreleased = true` so it polls QFX until bookings open.
- `seat`: format like `"J-8"`. Some QFX halls number rows right-to-left; the scraper reads `sl_col_num` from the seat-layout JSON so it clicks the right cell.
- `start` / `end` / `dates`: 24h inclusive window (`18:00` to `19:00`). Empty `dates = []` checks all listed dates.
- `[khalti]`: grab the `theatre` query param and the slug after `:` in a seat-map URL. Khalti is read-only and just sends you a link to sign in and book.

## checkout mode

By default `mode = "alert"` just notifies you. If you want it to click the seat and grab a guest checkout link, read QFX's terms first (https://www.qfxcinemas.com/tnc) and set:

```toml
mode = "checkout"
accept_terms = true
max_attempts = 2
retry_after_secs = 480
retry_window_secs = 900
```

It clicks the seat, opens the summary, ticks terms, skips the snacks page if it pops up, and verifies the payment URL + movie + cinema + date/time + seat + countdown timer before notifying. On macOS (when `headless = true` and `desktop = true`) it also `open`s the link in your browser.

A couple safety rails so it doesn't go haywire:
- attempt claims get written to `.state/<campaign>/` before clicking, so restarts won't bypass `max_attempts`
- it only retries if the payment page explicitly says the session expired, and only after checking the same show is still available in a fresh browser
- use a fresh `campaign` name for a new movie/booking

## discord

Put the webhook in a private channel since anyone with the checkout link can open it. Either set `QFX_DISCORD_WEBHOOK` in your env or save the URL to a `chmod 600` file outside the repo and point `webhook_file` at it (use the file if running under launchd):

```sh
mkdir -p ~/.config/seatwatch && chmod 700 ~/.config/seatwatch
touch ~/.config/seatwatch/discord && chmod 600 ~/.config/seatwatch/discord
```

Run `doctor` after editing to make sure it works.

## running in the background (macos)

```sh
scripts/mac-service install
scripts/mac-service status
tail -f .state/watch.log .state/errors.log
```

Don't move the repo folder after installing (the plist points at `$PWD`). Re-run `install` after rebuilding, or `scripts/mac-service remove` to stop/uninstall it.

## quirks / testing

- If Cloudflare / QFX throws a human verification page, it bails out immediately. No captcha solving.
- If a seat is VIP/blocked, multi-select, or ambiguous in the layout JSON, it skips it instead of guessing.
- Only one `watch` process can hold `.state/<campaign>/running.lock` at a time.
- QFX and Khalti change their frontend markup sometimes, so things might break randomly.

```sh
cargo test --locked
cargo test --locked -- --include-ignored   # runs checkout flow against a local chrome fixture
```
