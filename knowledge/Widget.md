---
type: concept
title: "Widget"
description: "A kind of content a publication can carry, such as Hacker News, weather or trivia: its settings fields, its default slot and how it fetches and renders content into the room it gets."
tags:
  - widgets
importance: Critical
timestamp: 2026-12-21
---

# Widget

A widget is a kind of content that can go in a [[Publication]]: Hacker News, the weather, the agenda, a trivia question, a daily prompt and so on. It defines the settings fields it needs, the default [[Slot]] of a new section of its kind, and how it fetches its content and renders it to fit the room its slot gives it. A widget is the type, not a placed instance: each placed block is a [[Section]], and the same widget can fill several sections with different settings.

## Related

- [[Section]]
- [[Slot]]
- [[Publication]]
- [[Issue]]

## In code

- Trait `widgets::Widget` (`src/widgets/mod.rs`): `id` (the stable id stored in `publication.toml`), `name` (shown in the settings page and as the default section title), `fields`, `slot` (the default size and width, a full-width third unless overridden), `setup` (what the settings still lack, shown on the section's block in the make-up; the issue then prints only "not set up", so setup instructions never reach paper) and `fetch`, which takes the section's settings and a `Ctx` and returns an `Output` (`typst`, the section body, and `digest`, plain text the Editorial widget reads).
- `widgets::registry` lists every widget in the order the settings page offers them; `widgets::find` looks one up by id. New widgets are registered there, one module per widget under `src/widgets/`.
- `Field` (`key`, `label`, `kind`, `default`, `required`) and `FieldKind` (`Text`, `Lines`, `Number`, `Bool`, `Select`, `Secret`, `Stops`) describe the settings. `Stops` is the Public transport widget's stop picker: stored as text (`Name | id; …`, plain names still allowed), edited in the settings page with a search on `GET /api/transport/stops?q=`. `widgets::with_defaults`, `check` and `missing` fill in defaults, validate stored settings and flag a required field left empty.
- `Ctx` is what a widget gets to fetch with: `http`, `llm` (`None` in plain mode), `lang` (the publication language), `room` (the slot's space, `slot::Room`) and `dir` (the publication's directory, for a small file of its own).
- `issue::build` calls each section's widget; the Editorial widget is the exception and is written last from the other sections' digests (`editorial::write`).
- Current widgets, by id and name: `hackernews` Hacker News, `weather` Weather by hours, `puzzles` Puzzles, `onthisday` On this day, `markets` Markets, `editorial` Editorial, `agenda` Agenda, `rss` RSS / Atom headlines, `email` Email digest, `tasks` Tasks (Todoist), `github` GitHub, `homeassistant` Home Assistant, `podcasts` Podcasts & YouTube, `sports` Sports results & fixtures, `transport` Public transport, `prompt` Daily prompt, `trivia` Trivia.
