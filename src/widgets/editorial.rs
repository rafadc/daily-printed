//! A short opening column about the rest of the edition. Unlike other widgets it reads what the
//! other sections fetched, so `edition.rs` runs it after them and calls [`write`] directly.

use super::{Ctx, Field, FieldKind, Output, Widget, get_str, text};
use crate::i18n::{self, t, tf};
use anyhow::Result;
use async_trait::async_trait;

pub const ID: &str = "editorial";

pub struct Editorial;

/// What another section of the edition printed, as the editorial sees it.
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
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "From the editor"),
            Field::new(
                "length",
                "Length (with an LLM)",
                FieldKind::Select(&["short", "medium", "long"]),
                "short",
            ),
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

    /// Only reached without an edition around it; the edition calls [`write`].
    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        write(s, ctx, 1, &[]).await
    }
}

/// Write the column about `edition` for an editorial placed on `page`. With an LLM it's prose;
/// without one (or if it fails) it's an "In today's edition" list of the sections.
pub async fn write(s: &toml::Table, ctx: &Ctx<'_>, page: usize, edition: &[Digest]) -> Result<Output> {
    let same_page = get_str(s, "scope") == "this page";
    let picked: Vec<&Digest> = edition.iter().filter(|d| !same_page || d.page == page).collect();
    if picked.is_empty() {
        return Ok(Output {
            typst: format!(
                "#text(fill: muted, style: \"italic\", {})",
                text(t(ctx.lang, "Nothing else in today's edition yet."))
            ),
            digest: String::new(),
        });
    }
    if let Some(llm) = ctx.llm {
        // The LLM providers set their own request timeouts.
        match llm.complete(&system(s, ctx.lang), &prompt(&picked), 900).await {
            Ok(t) => return Ok(column(&t)),
            Err(e) => eprintln!("editorial: LLM failed, printing the plain list: {e:#}"),
        }
    }
    Ok(contents(&picked, page, ctx.lang))
}

fn system(s: &toml::Table, lang: &str) -> String {
    let words = match get_str(s, "length") {
        "long" => "220-300",
        "medium" => "130-180",
        _ => "70-110",
    };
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

/// LLM prose in two columns, one Typst paragraph per paragraph of text.
fn column(t: &str) -> Output {
    let paras: Vec<String> =
        t.split("\n\n").map(str::trim).filter(|p| !p.is_empty()).map(|p| format!("#{}", text(p))).collect();
    Output {
        typst: format!("#columns(2, gutter: 1.4em)[\n#set text(size: 10.5pt)\n{}\n]", paras.join("\n\n")),
        digest: t.to_string(),
    }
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
                Some(h) => format!("[#strong({}): #{}{where_}]", text(&d.title), text(&h)),
                None => format!("[#strong({}){where_}]", text(&d.title)),
            }
        })
        .collect();
    let lines: Vec<String> = picked.iter().map(|d| format!("- {}", d.title)).collect();
    Output {
        typst: format!(
            "#kicker({})\n#list(tight: true, {})",
            text(t(lang, "In today's edition")),
            items.join(", ")
        ),
        digest: lines.join("\n"),
    }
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
mod tests {
    use super::*;
    use crate::llm::Llm;
    use crate::render::{self, Edition, RenderedSection};

    /// Digests as the hackernews and weather widgets write them.
    fn edition() -> Vec<Digest> {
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
        let ed = Edition {
            title: "Test".into(),
            date: "today".into(),
            lang: "en".into(),
            color: false,
            pages: vec![vec![RenderedSection { title: "From the editor".into(), body: Ok(typst.into()) }]],
        };
        assert!(render::pdf(render::source(&ed)).is_ok(), "{typst}");
    }

    #[tokio::test]
    async fn plain_mode_lists_section_headlines() {
        let http = reqwest::Client::new();
        let ctx = Ctx { http: &http, llm: None, lang: "en" };
        let out = write(&settings(&[]), &ctx, 1, &edition()).await.unwrap();
        assert!(out.typst.contains("In today's edition"));
        assert!(out.typst.contains(
            r#"#strong("Hacker News"): #"A tiny printer driver in 500 lines (example.com): Notes"#
        ));
        assert!(out.typst.contains("p. 2"), "other pages are marked: {}", out.typst);
        compiles(&out.typst);

        let only_here = write(&settings(&[("scope", "this page")]), &ctx, 1, &edition()).await.unwrap();
        assert!(!only_here.typst.contains("Weather"));
        let nothing = write(&settings(&[("scope", "this page")]), &ctx, 3, &edition()).await.unwrap();
        assert!(nothing.typst.contains("Nothing else"));
        compiles(&nothing.typst);
    }

    #[tokio::test]
    async fn llm_writes_the_column_and_falls_back_to_the_list() {
        let http = reqwest::Client::new();
        let s = settings(&[("tone", "witty")]);
        let llm = FakeLlm(Ok("A *quiet* day, #at home.\n\nTea at four."));
        let out = write(&s, &Ctx { http: &http, llm: Some(&llm), lang: "es" }, 1, &edition()).await.unwrap();
        assert!(out.typst.contains(r##"#"A *quiet* day, #at home.""##), "{}", out.typst);
        assert!(out.typst.contains("columns(2"));
        compiles(&out.typst);

        let broken = FakeLlm(Err("rate limited"));
        let out =
            write(&s, &Ctx { http: &http, llm: Some(&broken), lang: "es" }, 1, &edition()).await.unwrap();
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
