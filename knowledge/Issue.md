---
type: concept
title: "Issue"
description: "One generated copy of a publication for a given date: the rendered PDF that is previewed or sent to the printer."
tags:
  - domain
importance: Critical
timestamp: 2026-12-20
---

# Issue

An issue is one generated copy of a [[Publication]] for a given date. It is built by fetching every section of the publication and rendering them into a PDF, which is then previewed or sent to the printer. The newest printed issue is kept in the data dir.

## Related

- [[Publication]]

## In code

- `render::Edition` (`src/render.rs`): title, date, language and the rendered pages of one issue; `render::edition_pdf` turns it into a PDF.
- Module `edition` (`src/edition.rs`): `edition::build` builds today's issue, `edition::print` sends it to the printer and writes `<data dir>/last-edition.pdf`.
- `print_edition` (`src/main.rs`) builds and prints; used by `print-now` and the scheduler. `preview` and `/preview.pdf` build one without printing.
- Typst variables `edition-title`, `edition-date`, `edition-lang` in the render preamble; UI and CLI help text say "edition".
- Naming gap: the code says "edition" where the concept says "issue".
