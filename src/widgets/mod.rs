//! Widgets produce the sections of the newspaper. See CONTRIBUTING.md for how to add one.

use crate::llm::Llm;
use crate::slot::{Room, Size, Slot, Width};
use anyhow::Result;
use async_trait::async_trait;

pub mod agenda;
pub mod editorial;
pub mod email;
pub mod github;
pub mod hackernews;
pub mod homeassistant;
pub mod markets;
pub mod onthisday;
pub mod podcasts;
pub mod prompt;
pub mod puzzles;
pub mod rss;
pub mod sports;
pub mod tasks;
pub mod transport;
pub mod trivia;
pub mod weather;

/// Every widget, in the order the settings page offers them. Register new widgets here.
pub fn registry() -> Vec<Box<dyn Widget>> {
    vec![
        Box::new(hackernews::HackerNews),
        Box::new(weather::Weather),
        Box::new(puzzles::Puzzles),
        Box::new(onthisday::OnThisDay),
        Box::new(markets::Markets),
        Box::new(editorial::Editorial),
        Box::new(agenda::Agenda),
        Box::new(rss::Rss),
        Box::new(email::Email),
        Box::new(tasks::Tasks),
        Box::new(github::GitHub),
        Box::new(homeassistant::HomeAssistant),
        Box::new(podcasts::Podcasts),
        Box::new(sports::Sports),
        Box::new(transport::Transport),
        Box::new(prompt::Prompt),
        Box::new(trivia::Trivia),
    ]
}

pub fn find(id: &str) -> Option<Box<dyn Widget>> {
    registry().into_iter().find(|w| w.id() == id)
}

#[async_trait]
pub trait Widget: Send + Sync {
    /// Stable id stored in publication.toml.
    fn id(&self) -> &'static str;
    /// Human name for the settings page.
    fn name(&self) -> &'static str;
    /// Settings shown in the settings form; defaults are filled in before `fetch`.
    fn fields(&self) -> Vec<Field>;
    /// Size and width of a new section of this widget, and of old ones that don't set them.
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    /// What the settings still lack before this section can print, e.g. "Add at least one feed
    /// URL". The settings page shows it on the section's block; the issue only prints "not set up"
    /// and `fetch` is not called, so setup instructions never reach paper.
    fn setup(&self, _settings: &toml::Table) -> Option<String> {
        None
    }
    /// Fetch data and render it as a Typst snippet (see `render.rs` for the helpers in scope).
    /// The snippet must fit `ctx.room`: show only as much as fits, through [`fit`] or [`prose`].
    async fn fetch(&self, settings: &toml::Table, ctx: &Ctx<'_>) -> Result<Output>;
}

#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub http: &'a reqwest::Client,
    /// `None` in plain mode.
    pub llm: Option<&'a dyn Llm>,
    /// Publication language, a BCP 47 code. Fixed text goes through `crate::i18n`.
    pub lang: &'a str,
    /// The space this section has on its page, to decide how much to fetch and print.
    pub room: Room,
    /// The publication's directory in the data dir, where a widget may keep a small file of its
    /// own (e.g. `trivia.json`). `None` when there is none, as in tests.
    pub dir: Option<&'a std::path::Path>,
}

pub struct Output {
    /// Typst markup for the section body. Wrap all external text with [`text`].
    pub typst: String,
    /// Plain-text digest the editorial widget reads to sum up the issue.
    pub digest: String,
}

pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    pub default: toml::Value,
    /// The widget prints nothing until this is filled in; the make-up flags it on the block.
    pub required: bool,
}

pub enum FieldKind {
    Text,
    /// Text with one entry per line: a text area in the settings form.
    Lines,
    Number,
    Bool,
    Select(&'static [&'static str]),
    /// A credential: stored like `Text`, but never echoed back by the settings page.
    /// Submitting it blank keeps the stored value.
    Secret,
    /// Public transport stops: stored like `Text` (see `transport::parse_stops`), edited with a
    /// stop search in the settings page.
    Stops,
}

impl Field {
    pub fn new(
        key: &'static str,
        label: &'static str,
        kind: FieldKind,
        default: impl Into<toml::Value>,
    ) -> Self {
        Self { key, label, kind, default: default.into(), required: false }
    }

    pub fn required(self) -> Self {
        Self { required: true, ..self }
    }

    /// Convert a submitted form value (None = absent, e.g. unchecked box) to a typed TOML value.
    /// `Err` is a message for the user; invalid values must not be saved.
    pub fn parse(&self, raw: Option<&str>) -> Result<toml::Value, String> {
        match (&self.kind, raw.map(str::trim)) {
            (FieldKind::Bool, v) => Ok(toml::Value::Boolean(v.is_some())),
            (_, None) | (FieldKind::Number, Some("")) => Ok(self.default.clone()),
            (FieldKind::Number, Some(v)) => {
                v.parse().map(toml::Value::Integer).map_err(|_| format!("{v:?} is not a whole number"))
            }
            (FieldKind::Select(opts), Some(v)) if !opts.contains(&v) => Err(one_of(opts)),
            (_, Some(v)) => Ok(toml::Value::String(v.to_string())),
        }
    }
}

fn one_of(opts: &[&str]) -> String {
    format!("must be one of: {}", opts.join(", "))
}

/// Check stored settings (publication.toml can be edited by hand) before a widget runs.
pub fn check(fields: &[Field], settings: &toml::Table) -> Result<(), String> {
    for f in fields {
        let Some(v) = settings.get(f.key) else { continue };
        let ok = match f.kind {
            FieldKind::Text | FieldKind::Lines | FieldKind::Secret | FieldKind::Stops => v.is_str(),
            FieldKind::Number => v.is_integer(),
            FieldKind::Bool => v.is_bool(),
            FieldKind::Select(opts) => v.as_str().is_some_and(|s| opts.contains(&s)),
        };
        if !ok {
            if let FieldKind::Secret = f.kind {
                return Err(format!("invalid setting {}: must be text", f.key)); // don't echo it
            }
            let hint = match f.kind {
                FieldKind::Select(opts) => one_of(opts),
                FieldKind::Number => "must be a whole number".into(),
                FieldKind::Bool => "must be true or false".into(),
                FieldKind::Text | FieldKind::Lines | FieldKind::Secret | FieldKind::Stops => {
                    "must be text".into()
                }
            };
            return Err(format!("invalid setting {} = {v}: {hint}", f.key));
        }
    }
    Ok(())
}

/// "Fill in: IMAP server" for the first required field left empty. Saving still works, so a new
/// section can be added first and filled in after; the make-up shows this on its block.
pub fn missing(fields: &[Field], settings: &toml::Table) -> Option<String> {
    let f = fields.iter().find(|f| {
        f.required && settings.get(f.key).and_then(|v| v.as_str()).is_none_or(|v| v.trim().is_empty())
    })?;
    Some(format!("Fill in: {}", f.label))
}

/// A settings parse result as a [`Widget::setup`] message.
pub fn problem<T>(r: Result<T>) -> Option<String> {
    r.err().map(|e| format!("{e:#}"))
}

/// Section settings with every missing key filled from the field defaults.
pub fn with_defaults(fields: &[Field], settings: &toml::Table) -> toml::Table {
    let mut out = settings.clone();
    for f in fields {
        out.entry(f.key).or_insert_with(|| f.default.clone());
    }
    out
}

pub fn get_str<'a>(s: &'a toml::Table, key: &str) -> &'a str {
    s.get(key).and_then(|v| v.as_str()).unwrap_or_default()
}

pub fn get_int(s: &toml::Table, key: &str) -> i64 {
    s.get(key).and_then(|v| v.as_integer()).unwrap_or_default()
}

/// Typst call showing as many whole `items` (Typst expressions, e.g. `[...]` or `block(...)`) as
/// fit the section, in reading order down `cols` columns, then "…and N more" for the rest. `total`
/// counts the items that exist, including any not passed in.
pub fn fit(items: &[String], cols: usize, total: usize) -> String {
    fit_with(items, cols, total, "")
}

/// [`fit`] with extra named arguments for the Typst `fit`, e.g. `"spacing: 0.3em"`.
pub fn fit_with(items: &[String], cols: usize, total: usize, extra: &str) -> String {
    let list = if items.is_empty() { "()".to_string() } else { format!("({},)", items.join(", ")) };
    let extra = if extra.is_empty() { String::new() } else { format!(", {extra}") };
    format!("#fit({list}, cols: {cols}, total: {}{extra})\n", total.max(items.len()))
}

/// Typst call showing the largest `k` <= `n` for which `build` (a Typst expression using `k`, e.g.
/// a table of `rows.slice(0, k)`) fits the section, then "…and N more" for the rest of `total`.
pub fn fit_n(n: usize, total: usize, build: &str) -> String {
    format!("#fit-n({n}, total: {}, k => {build})\n", total.max(n))
}

/// Typst call printing prose in `cols` columns, cut after the last whole sentence that fits.
/// Paragraphs are separated by blank lines.
pub fn prose(t: &str, cols: usize) -> String {
    let mut parts = vec![];
    for p in t.split("\n\n").map(str::trim).filter(|p| !p.is_empty()) {
        if !parts.is_empty() {
            parts.push(text("\n"));
        }
        parts.extend(sentences(p).iter().map(|s| text(s)));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("#prose(({},), cols: {cols})\n", parts.join(", "))
}

/// Split a paragraph after `.`, `!` or `?` followed by a space.
fn sentences(p: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = 0;
    let b = p.as_bytes();
    for i in 0..b.len().saturating_sub(1) {
        if matches!(b[i], b'.' | b'!' | b'?') && b[i + 1] == b' ' {
            out.push(p[start..=i].trim());
            start = i + 1;
        }
    }
    out.push(p[start..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// Escape arbitrary text as a Typst string literal, e.g. `#text("…")` → use as `#{text(x)}` or
/// pass to helper functions. External text must never be pasted into markup raw.
pub fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `n` words of filler, for oversized test data.
#[cfg(test)]
pub fn long(n: usize) -> String {
    vec!["word"; n].join(" ")
}

/// A whole page, for widget tests.
#[cfg(test)]
pub fn full_room() -> Room {
    Room::new(Slot::PAGE, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers "summary" and keeps every system prompt it was given.
    #[derive(Default)]
    pub struct RecordingLlm(std::sync::Mutex<Vec<String>>);

    impl RecordingLlm {
        pub fn systems(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Llm for RecordingLlm {
        async fn complete(&self, system: &str, _: &str, _: u32) -> Result<String> {
            self.0.lock().unwrap().push(system.to_string());
            Ok("summary".into())
        }
    }

    /// Every widget fed far more than fits, on a five-page issue with full and half-width slots
    /// of every size: exactly five sheets, and nothing falls back to an error note.
    #[test]
    fn oversized_widgets_print_exactly_the_configured_pages() {
        use crate::render::{Issue, RenderedSection};
        use crate::slot::Size::*;
        use Width::{Full as F, Half as H};
        type Make = fn(&Room) -> String;
        let pages: Vec<Vec<(Make, Size, Width)>> = vec![
            vec![
                (editorial::oversized, Third, F),
                (weather::oversized, Quarter, F),
                (homeassistant::oversized, Quarter, H),
                (transport::oversized, Quarter, H),
            ],
            vec![
                (hackernews::oversized, Half, F),
                (rss::oversized, Third, H),
                (podcasts::oversized, Half, H),
            ],
            vec![
                (puzzles::oversized, Half, F),
                (onthisday::oversized, Quarter, F),
                (markets::oversized, Quarter, H),
                (prompt::oversized, Quarter, H),
            ],
            vec![
                (email::oversized, Quarter, F),
                (github::oversized, Quarter, F),
                (tasks::oversized, Quarter, H),
                (agenda::oversized, Quarter, H),
                (sports::oversized, Quarter, H),
                (podcasts::oversized, Quarter, H),
            ],
            vec![
                (trivia::oversized, Third, H),
                (trivia::oversized, Quarter, H),
                (trivia::oversized, Half, F),
            ],
        ];
        let pages: Vec<Vec<RenderedSection>> = pages
            .iter()
            .enumerate()
            .map(|(i, page)| {
                page.iter()
                    .map(|&(make, size, width)| {
                        let slot = Slot::new(size, width);
                        RenderedSection {
                            slot,
                            ..RenderedSection::new("Section", Ok(make(&Room::new(slot, i + 1))))
                        }
                    })
                    .collect()
            })
            .collect();
        for (i, p) in pages.iter().enumerate() {
            assert!(
                crate::slot::plan(&p.iter().map(|s| s.slot).collect::<Vec<_>>()).1 <= crate::slot::PAGE,
                "page {i}"
            );
        }
        let ed = Issue { title: "Big".into(), date: "today".into(), lang: "en".into(), color: true, pages };
        assert_eq!(crate::render::page_count(&ed).unwrap(), 5);
    }

    /// Writes the sample issue shown in `docs/` (made-up and recorded data) to `$DOCS_SAMPLE_PDF`:
    /// `DOCS_SAMPLE_PDF=/tmp/sample.pdf cargo test docs_sample_issue -- --ignored`.
    #[test]
    #[ignore]
    fn docs_sample_issue() {
        use crate::render::{Issue, RenderedSection};
        use crate::slot::Size::*;
        type Make = fn(&Room) -> String;
        let sections: [(&str, Make, Size, Width); 4] = [
            ("Hacker News", hackernews::sample, Half, Width::Full),
            ("Weather", weather::sample, Quarter, Width::Full),
            ("On this day", onthisday::sample, Quarter, Width::Half),
            ("Markets", markets::sample, Quarter, Width::Half),
        ];
        let page = sections
            .iter()
            .map(|&(title, make, size, width)| {
                let slot = Slot::new(size, width);
                RenderedSection { slot, ..RenderedSection::new(title, Ok(make(&Room::new(slot, 1)))) }
            })
            .collect();
        let mut ed = Issue {
            title: "The Springfield Times".into(),
            date: "Monday, 21 December 2026".into(),
            lang: "en".into(),
            color: true,
            pages: vec![page],
        };
        let pdf = crate::render::issue_pdf(&mut ed).unwrap();
        std::fs::write(std::env::var("DOCS_SAMPLE_PDF").expect("set DOCS_SAMPLE_PDF"), pdf).unwrap();
    }

    #[test]
    fn prose_splits_sentences_and_paragraphs() {
        assert_eq!(sentences("One. Two? Three! Dr.Who"), ["One.", "Two?", "Three!", "Dr.Who"]);
        let p = prose("A b. C d.\n\nE.", 2);
        assert_eq!(p, "#prose((\"A b.\", \"C d.\", \"\\n\", \"E.\",), cols: 2)\n");
        assert_eq!(fit(&[], 1, 0), "#fit((), cols: 1, total: 0)\n");
        assert_eq!(fit(&["[a]".into()], 2, 5), "#fit(([a],), cols: 2, total: 5)\n");
    }

    #[test]
    fn text_escapes_typst_strings() {
        assert_eq!(text(r#"a "b" \c #d *e*"#), r#""a \"b\" \\c #d *e*""#);
        assert_eq!(text("x\ny\u{7}"), r#""x\ny""#);
    }

    #[test]
    fn field_parse() {
        let n = Field::new("n", "N", FieldKind::Number, 5);
        assert_eq!(n.parse(Some(" 12 ")), Ok(toml::Value::Integer(12)));
        assert_eq!(n.parse(Some("")), Ok(toml::Value::Integer(5)));
        assert!(n.parse(Some("nope")).is_err());
        let b = Field::new("b", "B", FieldKind::Bool, true);
        assert_eq!(b.parse(None), Ok(toml::Value::Boolean(false)));
        assert_eq!(b.parse(Some("on")), Ok(toml::Value::Boolean(true)));
    }

    #[test]
    fn invalid_secret_is_reported_without_its_value() {
        let mut s = toml::Table::new();
        s.insert("token".into(), 12345.into());
        let err = check(&[Field::new("token", "Token", FieldKind::Secret, "")], &s).unwrap_err();
        assert!(err.contains("token") && !err.contains("12345"), "{err}");
    }

    #[test]
    fn select_rejects_values_outside_its_options() {
        let u = Field::new("units", "Units", FieldKind::Select(&["celsius", "fahrenheit"]), "celsius");
        assert_eq!(u.parse(Some("fahrenheit")), Ok("fahrenheit".into()));
        assert_eq!(u.parse(Some("kelvin")), Err("must be one of: celsius, fahrenheit".into()));
        let mut s = toml::Table::new();
        s.insert("units".into(), "kelvin".into());
        let fields = [u];
        assert!(check(&fields, &s).unwrap_err().contains("units"));
        s.insert("units".into(), "celsius".into());
        assert_eq!(check(&fields, &s), Ok(()));
    }
}
