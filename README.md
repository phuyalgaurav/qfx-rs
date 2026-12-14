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
- `link`: prints the last saved checkout URL from `.state/<campaign>/checkout.url`

You can pass `--config PATH`, `--state DIR`, or `--source both|qfx|khalti` to any command, e.g. `./target/release/seatwatch check --source qfx`.

## config notes

Look at [example.toml](example.toml) for all fields. Keep `[khalti]` at the bottom if you use it, or delete that section completely to only check QFX.

- `movie_id` and `city_id`: grab them from QFX's booking URL, e.g. `/now-showing-booking/723/1/` -> `723` and `1`. Make sure `movie`, `city`, and `cinema` match the text shown on the page.
- `seat`: format like `"J-8"`. Some QFX halls number rows right-to-left; the scraper reads `sl_col_num` from the seat-layout JSON so it clicks the right cell.
- `start` / `end` / `dates`: 24h inclusive window (`18:00` to `19:00`). Empty `dates = []` checks all listed dates.
- `[khalti]`: grab the `theatre` query param and the slug after `:` in a seat-map URL. Khalti is read-only and just sends you a link to sign in and book.
