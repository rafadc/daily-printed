# Knowledge

The domain concepts of Daily Printed, one Markdown file per concept, in OKF (Open Knowledge Format). Read them before naming things in code or docs, and use the concept names. When a new domain term appears, add a concept file for it; when a concept changes, update its file.

## Convention

Each concept lives in `knowledge/<Concept>.md` and starts with YAML frontmatter:

```yaml
---
type: concept            # concept | metric
title: "Publication"     # matches the # heading
description: "One or two plain-text sentences, no markdown, <=250 chars."
tags:
  - domain               # from the tag vocabulary below
importance: Critical     # Critical | Important | Supporting
timestamp: 2026-12-20    # date last meaningfully updated
---
```

The body has:

- `# Title`
- 2–4 sentences of description. `[[Concept]]` links to another concept and resolves to `knowledge/<Concept>.md`.
- `## Related`: a list of wikilinks.
- `## In code`: the types, modules and config keys that implement the concept, and any gap between the concept name and the code name.

Run `knowledge/validate.sh` to check that every concept file has the required frontmatter fields.

## Concepts

| Concept | Importance | Summary |
|---|---|---|
| [[Publication]] | Critical | One configured newspaper: title, language, pages, sections, printer, schedule. |
| [[Issue]] | Critical | One generated copy of a publication for a date: the PDF that is previewed or printed. |
| [[Section]] | Critical | One placed block of a publication: one widget with its settings, on a page, in a slot. |
| [[Slot]] | Critical | The fixed box a section fills on its page: a share of the height, full width or one column. |
| [[Widget]] | Critical | A kind of content a publication can carry: its settings fields, default slot and how it fetches and renders. |

## Tag vocabulary

Keep it small; add a tag only when a concept needs it.

- `domain`: core newspaper concepts.
- `widgets`: widgets and the sections they fill.
