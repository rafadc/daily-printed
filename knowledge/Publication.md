---
type: concept
title: "Publication"
description: "One configured newspaper: its title, language, number of pages, sections and widgets, printer and schedule. Each publication generates issues; an instance can hold several."
tags:
  - domain
importance: Critical
timestamp: 2026-12-20
---

# Publication

A publication is one configured newspaper: its title, language, number of pages, the sections that fill those pages (each one a widget placed on a page), the printer it goes to and the schedule it prints on. Each publication generates [[Issue]]s, one per date it is built. An instance of Daily Printed can hold several publications, each printing on its own schedule and printer.

## Related

- [[Issue]]

## In code

Target naming, being applied by the follow-up rename PR:

- `config::Publication` (`src/config.rs`), one file per publication: `<data dir>/publications/<slug>/publication.toml`, where the slug comes from the title. An instance can hold several publications.
- Fields: `title`, `language`, `pages`, `sections` (`config::Section`: `widget`, `page`, `settings`), `printer` (`config::Printer`), `schedule` (`config::Schedule`), `llm` (`config::Llm`).
- A legacy `<data dir>/config.toml` is migrated on startup into one publication.

Until that PR lands, the code calls it `config::Config`, stored in `<data dir>/config.toml`, and only one publication per instance is supported.
