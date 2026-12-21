---
type: concept
title: "Section"
description: "One placed block of a publication: one widget with its own settings, on a page, at a position, in a slot. The same widget can appear in several sections."
tags:
  - domain
  - widgets
importance: Critical
timestamp: 2026-12-21
---

# Section

A section is one placed block of a [[Publication]]: one [[Widget]] with its own settings, on a page, at a position among that page's sections, filling a [[Slot]]. The same widget can appear in several sections, for example two RSS sections with different feeds. Every [[Issue]] prints each section under its title (the widget's name unless the settings give one). In the settings UI, a section is a block on the make-up page.

## Related

- [[Widget]]
- [[Slot]]
- [[Publication]]
- [[Issue]]

## In code

- `config::Section` (`src/config.rs`): `widget` (the widget id from `widgets::registry`), `page` (1-based), `size` and `width` (optional; `Section::slot` falls back to the widget's `Widget::slot`) and `settings` (a TOML table, the values of the widget's `fields`).
- There is no position field: a section's position is its order in `Publication::sections`, and `Publication::layout` groups the sections per page in that order.
- The make-up page (`src/web.rs`) draws one block per section, with its settings in the side panel. `add_section` adds one; moving, resizing and reordering blocks save the same `config::Section` values. Form fields are named after the section's index, `s{i}_…`.
- `issue::section` (`src/issue.rs`) fills in the widget's defaults, checks the settings and fetches one section into a `render::RenderedSection`.
