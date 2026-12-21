//! A short opening column about the rest of the issue. Unlike other widgets it reads what the
//! other sections fetched, so `issue.rs` runs it after them and calls [`write`] directly.

use super::{Ctx, Field, FieldKind, Output, Widget, fit_with, get_str, prose, text};
use crate::i18n::{self, t, tf};
use crate::slot::{Size, Slot, Width};
use anyhow::Result;
use async_trait::async_trait;

pub const ID: &str = "editorial";

pub struct Editorial;

/// What another section of the issue printed, as the editorial sees it.
pub struct Digest {
    /// 1-based page the section is on.
    pub page: usize,
    pub title: String,
    /// The section's [`Output::digest`].
    pub digest: String,
}

#[async_trait]
impl Widget for Editorial {
    fn id(&self) -> &'static str {
        ID
    }
    fn name(&self) -> &'static str {
        "Editorial"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "From the editor"),
            Field::new(
                "tone",
                "Tone (with an LLM)",
                FieldKind::Select(&["neutral", "witty", "serious"]),
                "neutral",
            ),
            Field::new(
                "scope",
                "Sections to sum up",
                FieldKind::Select(&["all pages", "this page"]),
                "all pages",
            ),
        ]
    }

    /// Only reached without an issue around it; the issue calls [`write`].
    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        write(s, ctx, 1, &[]).await
    }
}

/// Write the column about `issue` for an editorial placed on `page`. With an LLM it's prose;
/// without one (or if it fails) it's an "In today's issue" list of the sections.
pub async fn write(s: &toml::Table, ctx: &Ctx<'_>, page: usize, issue: &[Digest]) -> Result<Output> {
    let same_page = get_str(s, "scope") == "this page";
    let picked: Vec<&Digest> = issue.iter().filter(|d| !same_page || d.page == page).collect();
    if picked.is_empty() {
        return Ok(Output {
            typst: format!(
                "#text(fill: muted, style: \"italic\", {})",
                text(t(ctx.lang, "Nothing else in today's issue yet."))
            ),
            digest: String::new(),
        });
    }
    let cols = ctx.room.columns(2);
    if let Some(llm) = ctx.llm {
        // The LLM providers set their own request timeouts.
        let words = ctx.room.words(cols).clamp(30, 600);
        match llm.complete(&system(s, words, ctx.lang), &prompt(&picked), (words * 3) as u32 + 100).await {
            Ok(t) => return Ok(column(&t, cols)),
            Err(e) => eprintln!("editorial: LLM failed, printing the plain list: {e:#}"),
        }
    }
    Ok(contents(&picked, page, ctx.lang))
}

/// `words` is what fills the section; ask for a little less so it ends on its own.
fn system(s: &toml::Table, words: usize, lang: &str) -> String {
    let words = format!("about {}, never more than {words}", words * 4 / 5);
    let tone = match get_str(s, "tone") {
        "witty" => "Witty and playful, with a light touch of humour, never mean.",
        "serious" => "Serious and measured, like a broadsheet leader.",
        _ => "Warm, neutral and concise.",
    };
    format!(
        "You are the editor of a small personal newspaper printed every morning. Write the opening \
         editorial column ({words} words) tying together the most interesting items of today's \
         sections below. {tone} Plain prose in short paragraphs: no headings, no markdown, no lists. \
         Only mention things that are in the sections.{}",
        i18n::write_in(lang)
    )
}

fn prompt(picked: &[&Digest]) -> String {
    let sections: Vec<String> = picked.iter().map(|d| format!("## {}\n{}", d.title, d.digest)).collect();
    format!("Today's sections:\n\n{}", sections.join("\n\n"))
}

/// LLM prose in `cols` columns, cut after the last sentence that fits.
fn column(t: &str, cols: usize) -> Output {
    Output { typst: format!("#set text(size: 10.5pt)\n{}", prose(t, cols)), digest: t.to_string() }
}

/// Plain mode: one line per section with its first headline.
fn contents(picked: &[&Digest], page: usize, lang: &str) -> Output {
    let items: Vec<String> = picked
        .iter()
        .map(|d| {
            let where_ = if d.page == page {
                String::new()
            } else {
                format!(" #text(fill: muted)[· #{}]", text(&tf(lang, "p. {}", &[&d.page])))
            };
            match headline(&d.digest) {
                Some(h) => format!("[• #strong({}): #{}{where_}]", text(&d.title), text(&h)),
                None => format!("[• #strong({}){where_}]", text(&d.title)),
            }
        })
        .collect();
    let lines: Vec<String> = picked.iter().map(|d| format!("- {}", d.title)).collect();
    let head = format!("head: kicker({})", text(t(lang, "In today's issue")));
    Output { typst: fit_with(&items, 1, items.len(), &head), digest: lines.join("\n") }
}

/// First line of a digest, without list markers, cut to fit one or two printed lines.
fn headline(digest: &str) -> Option<String> {
    let line = digest.lines().map(|l| l.trim().trim_start_matches("- ").trim()).find(|l| !l.is_empty())?;
    const MAX: usize = 110;
    Some(match line.char_indices().nth(MAX) {
        Some((i, _)) => format!("{}…", line[..i].trim_end()),
        None => line.to_string(),
    })
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let words = super::long(3000);
    let prose = words.replace("word word word word word word word", "word word word word word word word.");
    column(&prose, room.columns(2)).typst
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Llm;
    use crate::render;

    /// Digests as the hackernews and weather widgets write them.
    fn issue() -> Vec<Digest> {
        vec![
            Digest {
                page: 1,
                title: "Hacker News".into(),
                digest: "- A tiny printer driver in 500 lines (example.com): Notes on a hobby project.\n\
                         - Show HN: A clock that only shows tea time (example.org)"
                    .into(),
            },
            Digest {
                page: 2,
                title: "Weather".into(),
                digest: "Weather in Exampleville: High 12°C · Low 3°C".into(),
            },
        ]
    }

    struct FakeLlm(Result<&'static str, &'static str>);

    #[async_trait]
    impl Llm for FakeLlm {
        async fn complete(&self, system: &str, prompt: &str, _: u32) -> Result<String> {
            assert!(system.contains("Witty") && system.ends_with("Write in Spanish."), "{system}");
            assert!(prompt.contains("## Weather\nWeather in Exampleville"), "{prompt}");
            self.0.map(String::from).map_err(anyhow::Error::msg)
        }
    }

    fn settings(pairs: &[(&str, &str)]) -> toml::Table {
        let mut s = toml::Table::new();
        for (k, v) in pairs {
            s.insert(k.to_string(), (*v).into());
        }
        super::super::with_defaults(&Editorial.fields(), &s)
    }

    fn compiles(typst: &str) {
        assert!(render::pdf(render::source(&render::sample(typst, Slot::PAGE))).is_ok(), "{typst}");
    }

    fn ctx<'a>(http: &'a reqwest::Client, llm: Option<&'a dyn Llm>, lang: &'a str) -> Ctx<'a> {
        Ctx { http, llm, lang, room: crate::slot::Room::new(Slot::PAGE, 1), dir: None }
    }

    #[tokio::test]
    async fn plain_mode_lists_section_headlines() {
        let http = reqwest::Client::new();
        let ctx = ctx(&http, None, "en");
        let out = write(&settings(&[]), &ctx, 1, &issue()).await.unwrap();
        assert!(out.typst.contains("In today's issue"));
        assert!(out.typst.contains(
            r#"#strong("Hacker News"): #"A tiny printer driver in 500 lines (example.com): Notes"#
        ));
        assert!(out.typst.contains("p. 2"), "other pages are marked: {}", out.typst);
        compiles(&out.typst);

        let only_here = write(&settings(&[("scope", "this page")]), &ctx, 1, &issue()).await.unwrap();
        assert!(!only_here.typst.contains("Weather"));
        let nothing = write(&settings(&[("scope", "this page")]), &ctx, 3, &issue()).await.unwrap();
        assert!(nothing.typst.contains("Nothing else"));
        compiles(&nothing.typst);
    }

    #[tokio::test]
    async fn llm_writes_the_column_and_falls_back_to_the_list() {
        let http = reqwest::Client::new();
        let s = settings(&[("tone", "witty")]);
        let llm = FakeLlm(Ok("A *quiet* day, #at home.\n\nTea at four."));
        let out = write(&s, &ctx(&http, Some(&llm), "es"), 1, &issue()).await.unwrap();
        assert!(out.typst.contains(r##""A *quiet* day, #at home.""##), "{}", out.typst);
        assert!(out.typst.contains("cols: 2"));
        compiles(&out.typst);

        let broken = FakeLlm(Err("rate limited"));
        let out = write(&s, &ctx(&http, Some(&broken), "es"), 1, &issue()).await.unwrap();
        assert!(out.typst.contains("En la edición de hoy") && out.typst.contains("pág. 2"), "{}", out.typst);
    }

    #[test]
    fn headline_takes_the_first_line_and_cuts_long_ones() {
        assert_eq!(headline("\n- First (a.com)\n- Second").as_deref(), Some("First (a.com)"));
        assert_eq!(headline("  "), None);
        let long = headline(&"word ".repeat(40)).unwrap();
        assert!(long.ends_with('…') && long.chars().count() <= 111, "{long}");
    }

    #[test]
    fn settings_are_validated() {
        let bad = settings(&[("tone", "angry")]);
        assert!(
            super::super::check(&Editorial.fields(), &bad).unwrap_err().contains("neutral, witty, serious")
        );
    }
}
