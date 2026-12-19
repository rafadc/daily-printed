# Daily Printed

A self-hosted daily newspaper, written by an agent, printed on your own printer.

Daily Printed runs at home as a single binary. Every day it fetches the things you
care about (Hacker News, the weather, …), optionally asks an LLM to summarize
articles and write a short front-page editorial, lays everything out as a
newspaper-style PDF and sends it to your CUPS printer.

![Settings page](docs/settings.png)
![A printed edition](docs/edition-page-1.png)

## Features

- **Settings page** in the browser (server-rendered, no JavaScript): number of
  pages, sections per page, printer, duplex, color or black & white, daily print time.
- **Widgets** you place on pages. Built in:
  - *Hacker News*: top stories with points, comments, domain and a short summary of
    the linked page (LLM summary when configured, otherwise the page's description
    or first paragraphs).
  - *Weather by hours*: today's hourly temperature, chance of rain and conditions,
    min/max, sunrise and sunset, from [Open-Meteo](https://open-meteo.com) (no API key).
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
  ghcr.io/rafadc/daily-printed:latest
```

- `latest` and `1.2.3` / `1.2` tags follow releases; `edge` follows `main`.
- `TZ` sets the time zone the daily schedule uses.
- `CUPS_SERVER` points the CUPS client at your CUPS server (the host, or a print
  server on your network). To use the host's CUPS socket instead, mount it:
  `-v /run/cups/cups.sock:/run/cups/cups.sock`.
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
| `--dry-run` / `DAILY_PRINTED_DRY_RUN` | off | Show the `lp` command instead of printing |
| `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` | | Used when no key is set in the settings |

The settings page has no authentication: keep it on localhost or your home network.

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
