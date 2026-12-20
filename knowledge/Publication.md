---
type: concept
title: "Publication"
description: "One configured newspaper: its title, language, number of pages, sections and widgets, printer and schedule. Each publication generates issues."
tags:
  - domain
importance: Critical
timestamp: 2026-12-20
---

# Publication

A publication is one configured newspaper: its title, language, number of pages, the sections that fill those pages (each one a widget placed on a page), the printer it goes to and the schedule it prints on. Each publication generates [[Issue]]s, one per date it is built. Today an instance of Daily Printed has exactly one publication.

## Related

- [[Issue]]

## In code

- `config::Config` (`src/config.rs`), stored in `<data dir>/config.toml` (`Config::path`, `Config::load`).
- Fields: `title`, `language`, `pages`, `sections` (`config::Section`: `widget`, `page`, `settings`), `printer` (`config::Printer`), `schedule` (`config::Schedule`). `llm` (`config::Llm`) also lives in `Config`, though it is an instance setting rather than part of the newspaper.
- Naming gap: the code calls it `Config`, not `Publication`.
- Only one publication per instance is supported today: one `config.toml` per data dir.
