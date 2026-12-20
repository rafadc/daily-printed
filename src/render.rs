//! Turns an edition into Typst source and compiles it to PDF with bundled fonts.

use crate::i18n;
use crate::widgets::text;
use anyhow::{Result, anyhow};
use typst_as_lib::TypstEngine;
use typst_layout::PagedDocument;

pub struct Edition {
    pub title: String,
    pub date: String,
    /// Publication language (BCP 47) for the fixed text and hyphenation.
    pub lang: String,
    pub color: bool,
    /// One entry per newspaper page.
    pub pages: Vec<Vec<RenderedSection>>,
}

pub struct RenderedSection {
    pub title: String,
    /// Typst body, or an error message to print instead.
    pub body: Result<String, String>,
}

/// Helpers in scope for every widget snippet: `accent`, `muted`, `kicker(..)`, `story(..)`.
const PREAMBLE: &str = r##"
#let muted = luma(90)
#set page(paper: "a4", margin: (x: 1.3cm, top: 1.3cm, bottom: 1.5cm),
  footer: context {
    set text(size: 7.5pt, fill: muted)
    line(length: 100%, stroke: 0.4pt + muted)
    v(-0.4em)
    grid(columns: (1fr, 1fr), align: (left, right), edition-title + " · " + edition-date, [#(t-page) #counter(page).display()])
  })
#set text(font: "Libertinus Serif", size: 9.5pt, lang: edition-lang, hyphenate: true)
#set par(justify: true, leading: 0.52em, spacing: 0.7em)

#let kicker(body) = text(size: 7.5pt, weight: "bold", fill: accent, tracking: 0.06em, upper(body))

#let section(title, body) = block(width: 100%, breakable: true, above: 1.1em, below: 0.6em, {
  line(length: 100%, stroke: 1.6pt + black)
  v(-0.55em)
  line(length: 100%, stroke: 0.4pt + black)
  v(-0.2em)
  text(size: 13pt, weight: "bold", tracking: 0.04em, smallcaps(title))
  v(0.1em)
  body
})

#let masthead() = {
  align(center, {
    text(size: 38pt, weight: "bold", tracking: -0.01em, edition-title)
    v(-0.9em)
    line(length: 100%, stroke: 0.8pt)
    v(-0.6em)
    grid(columns: (1fr, auto, 1fr), align: (left, center, right),
      text(size: 8pt, upper(t-printed)),
      text(size: 9pt, style: "italic", edition-date),
      text(size: 8pt, upper(t-issue)))
    v(-0.6em)
    line(length: 100%, stroke: 2pt + accent)
  })
}

#let running-head() = {
  grid(columns: (1fr, 1fr), align: (left, right),
    text(size: 11pt, weight: "bold", edition-title), text(size: 8pt, style: "italic", edition-date))
  v(-0.6em)
  line(length: 100%, stroke: 1pt + accent)
}

#let unavailable(msg) = block(inset: 6pt, stroke: (left: 2pt + muted), text(fill: muted, style: "italic", t-could-not-load + ": " + msg))
"##;

pub fn source(ed: &Edition) -> String {
    let accent = if ed.color { r##"rgb("#9b1c1c")"## } else { "black" };
    let lang = &ed.lang;
    let mut src = format!(
        "#let edition-title = {}\n#let edition-date = {}\n#let edition-lang = {}\n#let accent = {accent}\n\
         #let t-printed = {}\n#let t-issue = {}\n#let t-page = {}\n#let t-could-not-load = {}\n{PREAMBLE}\n",
        text(&ed.title),
        text(&ed.date),
        text(i18n::language(lang).code),
        text(i18n::t(lang, "Printed at home")),
        text(i18n::t(lang, "No. 1 · Free")),
        text(i18n::t(lang, "Page")),
        text(i18n::t(lang, "Could not load")),
    );
    for (i, page) in ed.pages.iter().enumerate() {
        if i == 0 {
            src.push_str("#masthead()\n");
        } else {
            src.push_str("#pagebreak()\n#running-head()\n");
        }
        for s in page {
            let body = match &s.body {
                Ok(b) => format!("[\n{b}\n]"),
                Err(e) => format!("unavailable({})", text(e)),
            };
            src.push_str(&format!("#section({}, {body})\n", text(&s.title)));
        }
    }
    src
}

/// Compile the edition. If that fails, compile each section on its own, turn the ones that break
/// into a "could not load" note, and try again, so one bad widget never blanks the paper.
/// CPU-bound: call from `spawn_blocking` in async code.
pub fn edition_pdf(ed: &mut Edition) -> Result<Vec<u8>> {
    match pdf(source(ed)) {
        Ok(bytes) => return Ok(bytes),
        Err(e) => eprintln!("edition did not render ({e:#}); checking sections one by one"),
    }
    for s in ed.pages.iter_mut().flatten().filter(|s| s.body.is_ok()) {
        let alone = Edition {
            title: String::new(),
            date: String::new(),
            lang: ed.lang.clone(),
            color: false,
            pages: vec![vec![RenderedSection { title: s.title.clone(), body: s.body.clone() }]],
        };
        if let Err(e) = pdf(source(&alone)) {
            s.body = Err(format!("{e:#}"));
        }
    }
    pdf(source(ed))
}

/// Compile Typst source to PDF bytes. CPU-bound: call from `spawn_blocking` in async code.
pub fn pdf(src: String) -> Result<Vec<u8>> {
    let engine = TypstEngine::builder().main_file(src).fonts(typst_assets::fonts()).build();
    let doc: PagedDocument = engine.compile().output.map_err(|e| anyhow!("typst: {e}"))?;
    typst_pdf::pdf(&doc, &Default::default()).map_err(|e| anyhow!("pdf export: {e:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_pdf_offline_with_hostile_text() {
        let ed = Edition {
            title: "The #Daily \"Printed\"".into(),
            date: "Saturday, 19 December 2026".into(),
            lang: "en".into(),
            color: true,
            pages: vec![
                vec![RenderedSection { title: "News *#x*".into(), body: Ok("#lorem(80)".into()) }],
                vec![RenderedSection { title: "Weather".into(), body: Err("timeout <x>".into()) }],
            ],
        };
        let bytes = pdf(source(&ed)).unwrap();
        assert!(bytes.starts_with(b"%PDF"));
    }

    #[test]
    fn chrome_follows_the_language() {
        let mut ed = Edition {
            title: "El Diario".into(),
            date: "sábado, 19 de diciembre de 2026".into(),
            lang: "es".into(),
            color: false,
            pages: vec![vec![RenderedSection { title: "Salidas".into(), body: Err("x".into()) }]],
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
