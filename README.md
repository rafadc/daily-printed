# Daily Printed

A self-hosted daily newspaper, written by an agent, printed on your own printer.

Daily Printed runs at home as a single binary. Every day it fetches the things you
care about (Hacker News, the weather, …), optionally asks an LLM to summarize
articles and write a short editorial, lays everything out as a
newspaper-style PDF and sends it to your CUPS printer.

![Settings page](docs/settings.png)
![A printed edition](docs/edition-page-1.png)

## Features

- **Settings page** in the browser, drawn as the paper's make-up: each page at A4
  proportion with a block per section. Click a block to edit it or move it to another
  page. Also the number of pages, printer, duplex, color or black & white, daily print
  time and the agent. Server-rendered plain forms that work without JavaScript
  (scripts only add drag-and-drop), with its fonts bundled in the binary.
- **Widgets** you place on pages. Built in:
  - *Hacker News*: top stories with points, comments, domain and a short summary of
    the linked page (LLM summary when configured, otherwise the page's description
    or first paragraphs).
  - *RSS / Atom headlines*: latest items from a list of feeds, grouped by feed, with
    a cleaned-up summary from the feed's description. Items per feed or in total,
    and a maximum age in hours.
  - *Podcasts & YouTube*: new episodes and videos from the last N hours, from podcast
    RSS feeds and YouTube channels (by channel id, via YouTube's public channel feed,
    no API key), with show, duration when the feed has it, and a 1-2 sentence summary
    (LLM when configured, otherwise the cleaned, truncated description).
  - *Weather by hours*: today's hourly temperature, chance of rain and conditions,
    min/max, sunrise and sunset, from [Open-Meteo](https://open-meteo.com) (no API key).
  - *Puzzles*: a daily Sudoku (one solution, easy/medium/hard) and a word search
    (built-in words in the edition's language, or your own list), generated locally from the
    date, with yesterday's solutions in small print. No network.
  - *On this day*: events, births and deaths for today's date from Wikipedia's
    ["On this day" feed](https://api.wikimedia.org/wiki/Feed_API/Reference/On_this_day)
    (in the edition's language when Wikipedia has that feed, else English; no API key),
    plus an optional quote of the day from a small bundled list of public-domain quotes.
  - *Markets*: a watchlist of stocks, ETFs, indices (`AAPL, ^GSPC, VWCE.DE`) and
    cryptocurrencies (`crypto:bitcoin`) with last price, daily change and a 30-day
    sparkline. Stocks come from the Yahoo Finance chart endpoint (unofficial and
    undocumented, it may break without notice), crypto from the
    [CoinGecko](https://www.coingecko.com/en/api) public API. No API keys.
  - *Editorial*: a short opening column about the rest of the edition (all pages, or
    only its own page), written by the LLM in the length and tone you pick. Without an
    LLM it prints an "In today's edition" list of each section's headline. Configs
    from before it was a widget that had "write a front-page editorial" on (with an
    LLM set up) get one at the top of page 1 automatically.
  - *Agenda*: today's events (up to three days) from one or more iCalendar feeds
    (Google Calendar's secret iCal address, Nextcloud, Fastmail, any `.ics` URL),
    with recurring events, exceptions and time zones. The feed URLs are secrets: leave
    the setting empty and set `DAILY_PRINTED_AGENDA_URLS` (space separated) instead
    if you prefer to keep them out of `config.toml`.
  - *Email digest*: unread, flagged or recent messages from an IMAP folder with
    sender, subject, time and a one-line summary (LLM when configured, otherwise the
    first lines of the body). Read-only: messages are never marked as read. The
    password can come from `DAILY_PRINTED_IMAP_PASSWORD` instead of the config.
  - *Tasks (Todoist)*: today's and overdue tasks as a checklist with empty boxes to
    tick on paper, with due times, priorities and project names. Needs a Todoist API
    token (settings field or `DAILY_PRINTED_TODOIST_TOKEN`).
  - *GitHub*: pull requests awaiting your review, your open pull requests with CI
    status, issues assigned to you, and new releases of repositories you watch. Needs a
    GitHub token (settings field or `DAILY_PRINTED_GITHUB_TOKEN`) except for releases
    of public repositories.
  - *Home Assistant*: a snapshot of chosen entities (label, state and unit) and the
    battery sensors running low, from your Home Assistant REST API. Needs a long-lived
    access token (settings field or `DAILY_PRINTED_HA_TOKEN`).
  - *Sports*: yesterday's results and today's fixtures (or each team's latest result
    and next match) for the teams you follow, as a compact table, from
    [TheSportsDB](https://www.thesportsdb.com). Teams are names or TheSportsDB ids.
    Works with the free test key; set your own in the section settings or
    `DAILY_PRINTED_SPORTSDB_KEY`.
  - *Public transport*: planned departures from your stops in a morning time window
    (line, destination, time; cancellations struck through), optionally only some
    lines, from the open [Transitous](https://transitous.org) API (no API key).
    Stops are found by name; times are shown in the server's time zone (`TZ`).
- **One language for the whole edition** (English or Spanish, set under *Newspaper*):
  dates, headings and labels, the text the agent writes, Wikipedia, place and stop
  names, and the word search words. The settings page itself stays in English. See
  [CONTRIBUTING.md](CONTRIBUTING.md#adding-a-language) to add a language.
- **Optional agent**: Anthropic (Claude) or any OpenAI-compatible server
  (Ollama, llama.cpp, OpenAI…). Without one, everything works in plain mode.
- **Reproducible PDFs**: rendered with an embedded [Typst](https://typst.app)
  compiler and bundled fonts, so the paper looks the same on every machine.
- **Printing via CUPS** (`lp`), with a `--dry-run` mode that only shows the command.

## Install

### Cargo

```sh
cargo install --git https://github.com/rafadc/daily-printed
daily-printed serve          # open http://127.0.0.1:8080
```

Printing needs the CUPS client tools (`lp`, `lpstat`), e.g. `apt install cups-client`.

### Docker

Images for `linux/amd64` and `linux/arm64` (Raspberry Pi) are published to the
GitHub Container Registry:

```sh
docker run -d --name daily-printed --restart unless-stopped \
  -p 8080:8080 \
  -v daily-printed:/data \
  -e TZ=Europe/London \
  -e CUPS_SERVER=192.0.2.10 \
  -e DAILY_PRINTED_PASSWORD=change-me \
  ghcr.io/rafadc/daily-printed:latest
```

- `latest` and `1.2.3` / `1.2` tags follow releases; `edge` follows `main`.
- `TZ` sets the time zone the daily schedule uses.
- `CUPS_SERVER` points the CUPS client at your CUPS server (the host, or a print
  server on your network). To use the host's CUPS socket instead, mount it:
  `-v /run/cups/cups.sock:/run/cups/cups.sock`.
- `DAILY_PRINTED_PASSWORD` protects the web UI (see [Password](#password)). With
  Docker secrets, use `-e DAILY_PRINTED_PASSWORD_FILE=/run/secrets/daily_printed_password` instead.
- Add `-e ANTHROPIC_API_KEY=...` to enable the agent without storing the key in the config.

Build it yourself with `docker build -t daily-printed .`.

## Usage

```
daily-printed [--data-dir DIR] [--dry-run] <COMMAND>

Commands:
  serve       Run the settings web UI and the daily print scheduler
  print-now   Build today's edition and send it to the configured printer now
  preview     Build today's edition and write it to a PDF file
```

| Option / variable | Default | |
|---|---|---|
| `--data-dir` / `DAILY_PRINTED_DATA_DIR` | `$XDG_DATA_HOME/daily-printed` (`~/.local/share/daily-printed`) | Config and last printed edition |
| `--bind` / `DAILY_PRINTED_BIND` | `127.0.0.1:8080` | Address for `serve` |
| `--password` / `DAILY_PRINTED_PASSWORD` | none | Password for the web UI (`serve`); prefer the variable: flags show up in `ps` |
| `DAILY_PRINTED_PASSWORD_FILE` | | Read the password from this file (Docker secrets) |
| `--dry-run` / `DAILY_PRINTED_DRY_RUN` | off | Show the `lp` command instead of printing |
| `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` | | Used when no key is set in the settings |
| `DAILY_PRINTED_SPORTSDB_KEY` | free test key `123` | TheSportsDB key for the Sports widget, used when no key is set in its settings |

### Password

Set `DAILY_PRINTED_PASSWORD` and every page of the web UI (settings, preview,
print) asks for it through the browser's login prompt (HTTP Basic auth). Any
username works; `admin` is a fine choice. Without a password the UI is open to
anyone who can reach it, and `serve` logs a warning at startup.

Basic auth sends the password only base64-encoded, not encrypted. If the UI is
reachable beyond your own machine, put it behind HTTPS, for example a reverse
proxy such as Caddy or nginx with TLS.

## Configuration

Everything is editable from the settings page and stored in `config.toml` in the
data dir. See [`config.example.toml`](config.example.toml) for every option.

Each section is a widget instance with its own settings and a page number.
Sections on a page are printed in order; a page whose content doesn't fit flows
onto an extra sheet.

## Writing widgets

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise,
any contribution you submit shall be dual licensed as above, without additional terms.
