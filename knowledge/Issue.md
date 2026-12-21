---
type: concept
title: "Issue"
description: "One generated copy of a publication for a given date: the rendered PDF that is previewed or sent to the printer."
tags:
  - domain
importance: Critical
timestamp: 2026-12-21
---

# Issue

An issue is one generated copy of a [[Publication]] for a given date. It is built by fetching every [[Section]] of the publication from its [[Widget]] and rendering each one into its [[Slot]], one PDF page per configured page and never more, which is then previewed or sent to the printer. The newest printed issue of each publication is kept in the data dir.

## Related

- [[Publication]]
- [[Section]]
- [[Slot]]
- [[Widget]]

## In code

- `render::Issue` (`src/render.rs`): title, date, language and the rendered pages of one issue, each section with its slot (`render::RenderedSection`); `render::issue_pdf` turns it into a PDF.
- Module `issue` (`src/issue.rs`): `issue::build` builds today's issue of a publication, `issue::print` sends it to that publication's printer and writes `<data dir>/publications/<slug>/last-issue.pdf`.
- `print_issue` (`src/main.rs`) builds and prints one publication; used by `print` and the scheduler.
- The printed text keeps natural wording, and translations may say otherwise (Spanish says "edición").
