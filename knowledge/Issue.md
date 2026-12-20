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

An issue is one generated copy of a [[Publication]] for a given date. It is built by fetching every section of the publication and rendering them into a PDF, which is then previewed or sent to the printer. The newest printed issue of each publication is kept in the data dir.

## Related

- [[Publication]]

## In code

Target naming, being applied by the follow-up rename PR:

- `render::Issue` (`src/render.rs`): title, date, language and the rendered pages of one issue; `render::issue_pdf` turns it into a PDF.
- Module `issue` (`src/issue.rs`): `issue::build` builds today's issue of a publication, `issue::print` sends it to that publication's printer and writes `<data dir>/publications/<slug>/last-issue.pdf`.
- `print_issue` (`src/main.rs`) builds and prints one publication; used by `print-now` and the scheduler.
- The printed masthead and translations keep natural wording (Spanish may still say "edición").

Until that PR lands, the code says "edition" where the concept says "issue": `render::Edition`, `render::edition_pdf`, module `edition`, `print_edition`, `last-edition.pdf`, Typst variables `edition-title`/`edition-date`/`edition-lang`, and UI/CLI text.
