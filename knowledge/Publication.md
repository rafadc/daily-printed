---
type: concept
title: "Publication"
description: "One configured newspaper: its title, language, number of pages, sections and widgets, printer and schedule. Each publication generates issues; an instance can hold several."
tags:
  - domain
importance: Critical
timestamp: 2026-12-21
---

# Publication

A publication is one configured newspaper: its title, language, number of pages, the [[Section]]s that fill those pages (each one a [[Widget]] placed in a [[Slot]] on a page), the printer it goes to and the schedule it prints on. Each publication generates [[Issue]]s, one per date it is built. An instance of Daily Printed can hold several publications, each printing on its own schedule and printer.

## Related

- [[Issue]]
- [[Section]]
- [[Slot]]
- [[Widget]]

## In code

- `config::Publication` (`src/config.rs`). Each one lives in its own directory, `<data dir>/publications/<slug>/`, holding `publication.toml`, the PDF of its last issue and any small file a widget keeps there, such as `trivia.json`, the Trivia widget's last questions (`config::dir`, `Publication::load`, `Publication::save`). Widgets get that directory as `Ctx::dir`.
- The slug comes from the title (`config::slug`) and changes on a rename from the list. `config::list`, `create`, `duplicate`, `rename` and `delete` manage the publications on disk.
- Fields: `title`, `language`, `pages`, `sections` (`config::Section`: `widget`, `page`, `size`, `width`, `settings`), `printer` (`config::Printer`), `schedule` (`config::Schedule`), `llm` (`config::Llm`).
- `config::migrate_legacy` moves a pre-multi-publication `<data dir>/config.toml` into one publication on startup and keeps the old file as `config.toml.migrated`.
- The web UI lists publications at `/` and shows one at `/p/<slug>`. The CLI takes the slug: `print [SLUG]`, `preview OUT [SLUG]`.
- The scheduler (`src/main.rs`) prints each publication at its own time and on its own printer.
