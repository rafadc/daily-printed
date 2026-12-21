//! Turns an issue into Typst source and compiles it to PDF with bundled fonts.

use crate::i18n;
use crate::slot::{self, Slot};
use crate::widgets::text;
use anyhow::{Result, anyhow};
use typst_as_lib::TypstEngine;
use typst_layout::PagedDocument;

pub struct Issue {
    pub title: String,
    pub date: String,
    /// Publication language (BCP 47) for the fixed text and hyphenation.
    pub lang: String,
    pub color: bool,
    /// One entry per newspaper page; each one prints on exactly one sheet side.
    pub pages: Vec<Vec<RenderedSection>>,
}

pub struct RenderedSection {
    pub title: String,
    /// Typst body, or an error message to print instead.
    pub body: Result<String, String>,
    /// The box it gets on its page; nothing it prints leaves it.
    pub slot: Slot,
}

#[cfg(test)]
impl RenderedSection {
    /// A section filling a whole page.
    pub fn new(title: &str, body: Result<String, String>) -> Self {
        RenderedSection { title: title.into(), body, slot: Slot::PAGE }
    }
}

/// Helpers in scope for every widget snippet: `accent`, `muted`, `kicker(..)`, `fit(..)`,
/// `fit-n(..)`, `prose(..)`. The page sizes match `slot::geometry`.
const PREAMBLE: &str = r##"
#let muted = luma(90)
#set page(paper: "a4", margin: (x: 13mm, top: 13mm, bottom: 15mm),
  footer: context {
    set text(size: 7.5pt, fill: muted)
    line(length: 100%, stroke: 0.4pt + muted)
    v(-0.4em)
    grid(columns: (1fr, 1fr), align: (left, right), issue-title + " · " + issue-date, [#(t-page) #counter(page).display()])
  })
#set text(font: "Libertinus Serif", size: 9.5pt, lang: issue-lang, hyphenate: true)
#set par(justify: true, leading: 0.52em, spacing: 0.7em)

#let kicker(body) = text(size: 7.5pt, weight: "bold", fill: accent, tracking: 0.06em, upper(body))

#let more-line(n) = text(size: 8pt, style: "italic", fill: muted, t-more.replace("{}", str(n)))

// As many whole items as fit the space, in order down `cols` columns, then "…and N more" for the
// rest of `total`. Items are measured, never cut. `head` goes above them.
#let fit(items, cols: 1, total: none, head: none, gutter: 1.2em, spacing: 0.75em) = layout(size => {
  let total = if total == none { items.len() } else { total }
  let gut = gutter.to-absolute()
  let sp = spacing.to-absolute()
  let w = (size.width - gut * (cols - 1)) / cols
  let avail = size.height - if head == none { 0pt } else { measure(head, width: size.width).height + sp }
  // Items are measured only until one doesn't fit; the second pass reuses those heights.
  let pack(cap, last, known) = {
    let hs = known
    let out = range(cols).map(_ => ())
    let (c, used, k) = (0, 0pt, 0)
    while k < items.len() {
      if k == hs.len() { hs.push(measure(items.at(k), width: w).height) }
      let h = hs.at(k)
      let placed = false
      while not placed and c < cols {
        let room = if c == cols - 1 { last } else { cap }
        let need = if out.at(c).len() == 0 { h } else { used + sp + h }
        if need <= room {
          out.at(c).push(k)
          used = need
          placed = true
        } else {
          c += 1
          used = 0pt
        }
      }
      if not placed { break }
      k += 1
    }
    (out, k, hs)
  }
  let first = pack(avail, avail, ())
  let reserve = measure(more-line(total), width: w).height + sp
  let (out, k, _) = if first.at(1) < total {
    pack(avail, avail - reserve, first.at(2))
  } else if cols > 1 {
    // Everything fits: balance the columns by finding the shortest height that still holds all.
    let hs = first.at(2)
    let (lo, hi) = (calc.max(..hs, 0pt), avail)
    for _ in range(12) {
      let mid = (lo + hi) / 2
      if pack(mid, mid, hs).at(1) == items.len() { hi = mid } else { lo = mid }
    }
    pack(hi, hi, hs)
  } else { first }
  let more = total - k
  stack(spacing: sp, ..if head != none { (head,) } else { () },
    grid(columns: (w,) * cols, column-gutter: gut,
      ..out.enumerate().map(((c, idx)) => {
        let cells = idx.map(i => items.at(i))
        if c == cols - 1 and more > 0 { cells.push(more-line(more)) }
        stack(spacing: sp, ..cells)
      })))
})

// The largest `k` <= `n` for which `build(k)` (e.g. a table of the first k rows) fits the space,
// then "…and N more" for the rest of `total`.
#let fit-n(n, build, total: none) = layout(size => {
  let total = if total == none { n } else { total }
  let fits(k, room) = measure(build(k), width: size.width).height <= room
  let best(room) = {
    let (lo, hi) = (0, n)
    while lo < hi {
      let mid = calc.quo(lo + hi + 1, 2)
      if fits(mid, room) { lo = mid } else { hi = mid - 1 }
    }
    lo
  }
  let k = best(size.height)
  if k < total {
    k = best(size.height - measure(more-line(total), width: size.width).height - 0.75em.to-absolute())
  }
  build(k)
  if k < total { v(0.75em, weak: true); more-line(total - k) }
})

// Prose in `cols` columns, ending after the last whole sentence that fits. `parts` are sentences;
// "\n" between them starts a new paragraph.
#let prose(parts, cols: 1, gutter: 1.4em) = layout(size => {
  let gut = gutter.to-absolute()
  let w = (size.width - gut * (cols - 1)) / cols
  let body(k) = { for p in parts.slice(0, k) { if p == "\n" { parbreak() } else { p + " " } } }
  // A column can end up to a couple of lines short (widows, orphans): leave room for that.
  let room = size.height * cols - (cols - 1) * 2.6em.to-absolute() - 0.5em.to-absolute()
  let (lo, hi) = (0, parts.len())
  while lo < hi {
    let mid = calc.quo(lo + hi + 1, 2)
    if measure(block(width: w, body(mid))).height <= room { lo = mid } else { hi = mid - 1 }
  }
  let k = calc.max(lo, calc.min(1, parts.len()))
  if cols > 1 { columns(cols, gutter: gut, body(k)) } else { body(k) }
})

#let section(title, w, h, body) = block(width: w, height: h, clip: true, breakable: false, spacing: 0pt,
  grid(rows: (HEADmm, 1fr), block(height: HEADmm, width: 100%, clip: true, {
    line(length: 100%, stroke: 1.6pt + black)
    v(-0.55em)
    line(length: 100%, stroke: 0.4pt + black)
    v(-0.2em)
    text(size: 13pt, weight: "bold", tracking: 0.04em, smallcaps(title))
  }), body))

#let masthead() = {
  align(center, {
    text(size: 38pt, weight: "bold", tracking: -0.01em, issue-title)
    v(-0.9em)
    line(length: 100%, stroke: 0.8pt)
    v(-0.6em)
    grid(columns: (1fr, auto, 1fr), align: (left, center, right),
      text(size: 8pt, upper(t-printed)),
      text(size: 9pt, style: "italic", issue-date),
      text(size: 8pt, upper(t-issue)))
    v(-0.6em)
    line(length: 100%, stroke: 2pt + accent)
  })
}

#let running-head() = {
  grid(columns: (1fr, 1fr), align: (left, right),
    text(size: 11pt, weight: "bold", issue-title), text(size: 8pt, style: "italic", issue-date))
  v(-0.6em)
  line(length: 100%, stroke: 1pt + accent)
}

#let unavailable(msg) = block(inset: 6pt, stroke: (left: 2pt + muted), text(fill: muted, style: "italic", t-could-not-load + ": " + msg))
"##;

/// Error notes are cut to this many characters so they fit any slot.
const NOTE_MAX: usize = 240;

pub fn source(ed: &Issue) -> String {
    use crate::slot::geometry::*;
    let accent = if ed.color { r##"rgb("#9b1c1c")"## } else { "black" };
    let lang = &ed.lang;
    let mut src = format!(
        "#let issue-title = {}\n#let issue-date = {}\n#let issue-lang = {}\n#let accent = {accent}\n\
         #let t-printed = {}\n#let t-issue = {}\n#let t-page = {}\n#let t-could-not-load = {}\n#let t-more = {}\n{}\n",
        text(&ed.title),
        text(&ed.date),
        text(i18n::language(lang).code),
        text(i18n::t(lang, "Printed at home")),
        text(i18n::t(lang, "No. 1 · Free")),
        text(i18n::t(lang, "Page")),
        text(i18n::t(lang, "Could not load")),
        text(i18n::t(lang, "…and {} more")),
        PREAMBLE.replace("HEADmm", &format!("{SECTION_HEAD}mm")),
    );
    let fixed =
        |h: f64| format!("block(width: 100%, height: {h:.2}mm, clip: true, breakable: false, spacing: 0pt");
    for (i, page) in ed.pages.iter().enumerate() {
        let n = i + 1;
        if n == 1 {
            src.push_str(&format!("#{}, masthead())\n", fixed(MASTHEAD)));
        } else {
            src.push_str(&format!("#pagebreak()\n#{}, running-head())\n", fixed(RUNNING_HEAD)));
        }
        let body_h = body(n);
        src.push_str(&format!("#{})[\n", fixed(body_h)));
        let (places, _) = slot::plan(&page.iter().map(|s| s.slot).collect::<Vec<_>>());
        for (s, p) in page.iter().zip(places) {
            let unit = body_h / f64::from(slot::PAGE);
            let (x, w) = match p.column {
                None => (0.0, WIDTH),
                Some(c) => ((WIDTH + GUTTER) / 2.0 * c as f64, (WIDTH - GUTTER) / 2.0),
            };
            let y = unit * f64::from(p.top);
            let h = unit * f64::from(p.slot.size.twelfths()) - SECTION_GAP;
            let body = match &s.body {
                Ok(b) => format!("[\n{b}\n]"),
                Err(e) => format!("unavailable({})", text(&truncate(e, NOTE_MAX))),
            };
            src.push_str(&format!(
                "#place(top + left, dx: {x:.2}mm, dy: {y:.2}mm, section({}, {w:.2}mm, {h:.2}mm, {body}))\n",
                text(&s.title)
            ));
        }
        src.push_str("]\n");
    }
    src
}

/// At most `max` characters, with "…" when cut.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.into();
    }
    format!("{}…", s.chars().take(max).collect::<String>())
}

/// A sample issue of one page holding `body` as a section in `slot`, for tests.
#[cfg(test)]
pub fn sample(body: &str, slot: Slot) -> Issue {
    Issue {
        title: "Sample".into(),
        date: "today".into(),
        lang: "en".into(),
        color: false,
        pages: vec![vec![RenderedSection { slot, ..RenderedSection::new("Sample", Ok(body.into())) }]],
    }
}

/// Compile the issue. If that fails, compile each section on its own, turn the ones that break
/// into a "could not load" note, and try again, so one bad widget never blanks the paper.
/// CPU-bound: call from `spawn_blocking` in async code.
pub fn issue_pdf(ed: &mut Issue) -> Result<Vec<u8>> {
    match pdf(source(ed)) {
        Ok(bytes) => return Ok(bytes),
        Err(e) => eprintln!("issue did not render ({e:#}); checking sections one by one"),
    }
    for s in ed.pages.iter_mut().flatten().filter(|s| s.body.is_ok()) {
        let alone = Issue {
            title: String::new(),
            date: String::new(),
            lang: ed.lang.clone(),
            color: false,
            pages: vec![vec![RenderedSection { title: s.title.clone(), body: s.body.clone(), slot: s.slot }]],
        };
        if let Err(e) = pdf(source(&alone)) {
            s.body = Err(format!("{e:#}"));
        }
    }
    pdf(source(ed))
}

/// Compile Typst source to PDF bytes. CPU-bound: call from `spawn_blocking` in async code.
pub fn pdf(src: String) -> Result<Vec<u8>> {
    typst_pdf::pdf(&document(src)?, &Default::default()).map_err(|e| anyhow!("pdf export: {e:?}"))
}

fn document(src: String) -> Result<PagedDocument> {
    let engine = TypstEngine::builder().main_file(src).fonts(typst_assets::fonts()).build();
    engine.compile().output.map_err(|e| anyhow!("typst: {e}"))
}

/// Every text run on the issue's pages, each followed by a space.
#[cfg(test)]
pub fn text_of(ed: &Issue) -> Result<String> {
    Ok(tests::page_text(&document(source(ed))?))
}

/// Physical pages the issue prints on.
#[cfg(test)]
pub fn page_count(ed: &Issue) -> Result<usize> {
    Ok(document(source(ed))?.pages().len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_pdf_offline_with_hostile_text() {
        let ed = Issue {
            title: "The #Daily \"Printed\"".into(),
            date: "Saturday, 19 December 2026".into(),
            lang: "en".into(),
            color: true,
            pages: vec![
                vec![RenderedSection::new("News *#x*", Ok("#lorem(80)".into()))],
                vec![RenderedSection::new("Weather", Err("timeout <x>".into()))],
            ],
        };
        let bytes = pdf(source(&ed)).unwrap();
        assert!(bytes.starts_with(b"%PDF"));
    }

    /// Bodies far too big for their slots, error notes too, and a page with more sections than
    /// fit: still exactly one sheet per page.
    #[test]
    fn oversized_sections_never_add_pages() {
        use crate::slot::{Size::*, Width};
        let s = |body: Result<String, String>, size, width| RenderedSection {
            slot: Slot::new(size, width),
            ..RenderedSection::new("Section", body)
        };
        let huge = || Ok::<_, String>("#lorem(900)\n#table(columns: 2, ..range(150).map(str))".to_string());
        let ed = Issue {
            title: "Big".into(),
            date: "today".into(),
            lang: "en".into(),
            color: false,
            pages: vec![
                vec![
                    s(huge(), Half, Width::Full),
                    s(Err("x".repeat(20_000)), Quarter, Width::Half),
                    s(huge(), Quarter, Width::Half),
                ],
                vec![s(huge(), Full, Width::Half), s(huge(), Full, Width::Half)],
                // Over-full: 4 halves on one page.
                vec![
                    s(huge(), Half, Width::Full),
                    s(huge(), Half, Width::Full),
                    s(huge(), Half, Width::Full),
                    s(huge(), Half, Width::Full),
                ],
            ],
        };
        assert_eq!(page_count(&ed).unwrap(), 3);
        assert!(source(&ed).contains(&format!("{}…", "x".repeat(NOTE_MAX))), "error notes are cut");
    }

    #[test]
    fn more_line_counts_what_was_left_out() {
        let items: Vec<String> = (0..300).map(|i| format!("[Item {i}]")).collect();
        let body = crate::widgets::fit(&items, 2, 1000);
        let ed = sample(&body, Slot::new(crate::slot::Size::Quarter, crate::slot::Width::Full));
        let doc = document(source(&ed)).unwrap();
        let text = page_text(&doc);
        let shown = (0..300).filter(|i| text.contains(&format!("Item {i} "))).count();
        assert!(shown > 10 && shown < 300, "{shown} shown");
        assert!(text.contains(&format!("…and {} more", 1000 - shown)), "{text}");
        let es = Issue { lang: "es".into(), ..sample(&body, ed.pages[0][0].slot) };
        assert!(page_text(&document(source(&es)).unwrap()).contains(&format!("…y {} más", 1000 - shown)));
        // Everything fits: no line.
        let few = sample(&crate::widgets::fit(&items[..3], 1, 3), Slot::PAGE);
        assert!(!page_text(&document(source(&few)).unwrap()).contains("more"));
    }

    /// Every text run on the pages, each followed by a space.
    pub(super) fn page_text(doc: &PagedDocument) -> String {
        fn walk(frame: &typst_library::layout::Frame, out: &mut String) {
            for (_, item) in frame.items() {
                match item {
                    typst_library::layout::FrameItem::Group(g) => walk(&g.frame, out),
                    typst_library::layout::FrameItem::Text(t) => {
                        out.push_str(t.text.as_str());
                        out.push(' ');
                    }
                    _ => {}
                }
            }
        }
        let mut out = String::new();
        for p in doc.pages() {
            walk(&p.frame, &mut out);
        }
        out
    }

    #[test]
    fn chrome_follows_the_language() {
        let mut ed = Issue {
            title: "El Diario".into(),
            date: "sábado, 19 de diciembre de 2026".into(),
            lang: "es".into(),
            color: false,
            pages: vec![vec![RenderedSection::new("Salidas", Err("x".into()))]],
        };
        let src = source(&ed);
        for s in
            ["\"Impreso en casa\"", "\"N.º 1 · Gratis\"", "\"Página\"", "\"No se pudo cargar\"", "= \"es\""]
        {
            assert!(src.contains(s), "{s} in {src}");
        }
        assert!(!src.contains("Printed at home"));
        assert!(pdf(src).unwrap().starts_with(b"%PDF"));

        ed.lang = "xx".into(); // unknown: English
        let src = source(&ed);
        assert!(src.contains("\"Printed at home\"") && src.contains("= \"en\""), "{src}");
    }
}
