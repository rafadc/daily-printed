---
type: concept
title: "Slot"
description: "The fixed box a section gets on its page: a share of the page height and the full width or one of two columns. Nothing a section prints leaves its slot."
tags:
  - domain
  - widgets
importance: Critical
timestamp: 2026-12-21
---

# Slot

A slot is the fixed box one [[Section]] of a [[Publication]] fills on its page. It has a size, a quarter, a third, half or the whole of the page's content height (below the masthead or running head), and a width, the full page or one of two columns. A page's sections must fit: full-width sections stack down the page, and a run of one-column sections shares a band whose height is its taller column. Every printed [[Issue]] has exactly the configured number of pages because each section is drawn in its slot and clipped there; [[Widget]]s also get the slot's room and print only what fits, dropping whole items and saying "…and N more".

## Related

- [[Publication]]
- [[Issue]]
- [[Section]]
- [[Widget]]

## In code

- Module `slot` (`src/slot.rs`): `Size` (quarter, third, half, full, counted in twelfths of the page, `PAGE` = 12), `Width` (full, half), `Slot`, `plan` (places a page's slots and returns the height they use) and `Room` (the slot in millimetres minus the section heading, handed to widgets as `Ctx::room`). Page sizes are in `slot::geometry`.
- `config::Section` has optional `size` and `width`; `Section::slot` falls back to the widget's `Widget::slot` default, so configs from before slots still load. `Publication::plan` places every page; `Publication::page_use` and `Publication::overfull` come from it and report pages whose sections don't fit.
- `render::source` draws each page as a fixed-height block with every section placed in a clipped `block` of its slot. The Typst helpers `fit` (whole items down columns, then "…and N more"), `fit-n` (the most table rows that fit) and `prose` (ends at a sentence) make the content fit; `widgets::fit`, `fit_n` and `prose` write those calls.
- The make-up page (`src/web.rs`) draws blocks at their slot's real proportion from `Publication::plan`, the same plan its free-space text and over-full banner use. It lets you pick the size and width. An over-full sheet grows taller and hatches what spills past the page. Moving a section to another page, by "Move to page" or by drag-and-drop, keeps its slot. The move is refused, with the same message as adding, when the slot doesn't fit there. A drop only sets the page and position inputs and saves, so the server draws the result.
