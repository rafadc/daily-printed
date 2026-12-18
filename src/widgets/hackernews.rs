use super::{Ctx, Field, FieldKind, Output, Widget, get_int, text};
use crate::llm::Llm;
use anyhow::Result;
use async_trait::async_trait;
use scraper::{Html, Selector};
use serde::Deserialize;
use std::time::Duration;

const API: &str = "https://hacker-news.firebaseio.com/v0";
const PAGE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct HackerNews;

#[derive(Deserialize)]
struct Item {
    title: Option<String>,
    url: Option<String>,
    text: Option<String>,
    score: Option<i64>,
    descendants: Option<i64>,
}

struct Story {
    title: String,
    domain: String,
    points: i64,
    comments: i64,
    summary: Option<String>,
}

#[async_trait]
impl Widget for HackerNews {
    fn id(&self) -> &'static str {
        "hackernews"
    }
    fn name(&self) -> &'static str {
        "Hacker News"
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Hacker News"),
            Field::new("count", "Number of stories", FieldKind::Number, 8),
            Field::new("summaries", "Summarize linked pages", FieldKind::Bool, true),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let count = get_int(s, "count").clamp(1, 30) as usize;
        let summaries = s.get("summaries").and_then(|v| v.as_bool()).unwrap_or(true);
        let ids: Vec<u64> =
            ctx.http.get(format!("{API}/topstories.json")).send().await?.error_for_status()?.json().await?;
        let stories =
            futures::future::join_all(ids.into_iter().take(count).map(|id| story(id, summaries, ctx))).await;
        let stories: Vec<Story> = stories.into_iter().flatten().collect();
        if stories.is_empty() {
            anyhow::bail!("could not load any story");
        }
        Ok(render(&stories))
    }
}

/// `None` only when the item itself can't be loaded; a failing linked page just means no summary.
async fn story(id: u64, summaries: bool, ctx: &Ctx<'_>) -> Option<Story> {
    let item: Item = ctx.http.get(format!("{API}/item/{id}.json")).send().await.ok()?.json().await.ok()?;
    let domain = item
        .url
        .as_deref()
        .and_then(|u| reqwest::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_else(|| "news.ycombinator.com".into());
    let title = item.title.clone().unwrap_or_default();
    let summary = if !summaries {
        None
    } else {
        let extract = match (&item.url, &item.text) {
            (Some(url), _) => fetch_page(ctx.http, url).await.map(|html| extract(&html)),
            (None, Some(t)) => Some(Extract { meta: None, body: html_to_text(t) }),
            _ => None,
        };
        match extract {
            Some(e) => summarize(&title, &e, ctx.llm).await,
            None => None,
        }
    };
    Some(Story {
        title,
        domain,
        points: item.score.unwrap_or(0),
        comments: item.descendants.unwrap_or(0),
        summary,
    })
}

async fn fetch_page(http: &reqwest::Client, url: &str) -> Option<String> {
    let res = http.get(url).timeout(PAGE_TIMEOUT).send().await.ok()?.error_for_status().ok()?;
    let is_html = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_none_or(|ct| ct.contains("html"));
    if !is_html {
        return None;
    }
    tokio::time::timeout(PAGE_TIMEOUT, res.text()).await.ok()?.ok()
}

async fn summarize(title: &str, e: &Extract, llm: Option<&dyn Llm>) -> Option<String> {
    if let Some(llm) = llm.filter(|_| e.body.len() >= 200) {
        let article: String = e.body.chars().take(8000).collect();
        let prompt = format!("Title: {title}\n\nArticle text:\n{article}");
        match llm
            .complete(
                "You write for a printed newspaper. Summarize the article in 2-3 plain sentences. \
                 No preamble, no markdown.",
                &prompt,
                300,
            )
            .await
        {
            Ok(s) => return Some(s),
            Err(err) => eprintln!("hackernews: LLM summary failed for {title:?}: {err:#}"),
        }
    }
    plain_summary(e)
}

#[derive(Debug, PartialEq)]
pub struct Extract {
    /// `<meta name=description>` or `og:description`.
    pub meta: Option<String>,
    /// Readable paragraph text, in document order.
    pub body: String,
}

/// Pull a description and readable paragraphs out of an HTML page.
pub fn extract(html: &str) -> Extract {
    let doc = Html::parse_document(html);
    let sel = |s: &str| Selector::parse(s).expect("static selector");
    let meta =
        ["meta[name=description]", "meta[property='og:description']", "meta[name='twitter:description']"]
            .iter()
            .flat_map(|s| doc.select(&sel(s)).filter_map(|m| m.value().attr("content")).collect::<Vec<_>>())
            .map(clean)
            .find(|m| !m.is_empty());
    let paragraphs = |s: &str| -> Vec<String> {
        doc.select(&sel(s))
            .map(|p| clean(&p.text().collect::<String>()))
            .filter(|t| t.len() >= 60) // skips bylines, captions, cookie one-liners
            .collect()
    };
    let mut ps = paragraphs("article p, main p");
    if ps.is_empty() {
        ps = paragraphs("p");
    }
    Extract { meta, body: ps.join("\n") }
}

/// No-LLM summary: the meta description if it says something, else the first paragraphs.
pub fn plain_summary(e: &Extract) -> Option<String> {
    match &e.meta {
        Some(m) if m.len() >= 40 => Some(truncate(m, 400)),
        _ if !e.body.is_empty() => Some(truncate(&e.body.replace('\n', " "), 400)),
        _ => e.meta.clone(),
    }
}

fn html_to_text(fragment: &str) -> String {
    clean(&Html::parse_fragment(fragment).root_element().text().collect::<Vec<_>>().join(" "))
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Cut at a sentence end if one is reasonably close to `max`, else at a word, adding "…".
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    if let Some(i) = cut.rfind(". ").filter(|&i| i > max / 2) {
        return cut[..=i].to_string();
    }
    let word = cut.rfind(' ').map_or(cut.as_str(), |i| &cut[..i]);
    format!("{word}…")
}

fn render(stories: &[Story]) -> Output {
    let mut typst = String::from("#columns(3, gutter: 1.2em)[\n");
    let mut digest = String::new();
    for (i, s) in stories.iter().enumerate() {
        let size = if i == 0 { "14pt" } else { "11pt" };
        let meta = format!("{} · {} points · {} comments", s.domain, s.points, s.comments);
        typst.push_str(&format!(
            "#block(breakable: false, below: 0.9em)[#text(size: {size}, weight: \"bold\", hyphenate: false, {})\\\n#text(size: 7.5pt, fill: muted, {})",
            text(&s.title),
            text(&meta)
        ));
        if let Some(sum) = &s.summary {
            typst.push_str(&format!("\\\n#{}", text(sum)));
        }
        typst.push_str("]\n");
        digest.push_str(&format!("- {} ({meta})", s.title));
        if let Some(sum) = &s.summary {
            digest.push_str(&format!(": {sum}"));
        }
        digest.push('\n');
    }
    typst.push(']');
    Output { typst, digest }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r##"<html><head>
        <meta name="description" content="  A   tiny  description. ">
        <meta property="og:description" content="Open Graph says something longer about this article.">
        </head><body>
        <nav><p>Home · About · A navigation paragraph that is definitely long enough to count.</p></nav>
        <article>
          <p>By Jane</p>
          <p>The first real paragraph explains what happened in considerable detail today.</p>
          <p>A second paragraph adds context, with <a href="#">a link</a> and more words here.</p>
        </article></body></html>"##;

    #[test]
    fn extracts_meta_and_article_paragraphs() {
        let e = extract(PAGE);
        assert_eq!(e.meta.as_deref(), Some("A tiny description."));
        assert_eq!(
            e.body,
            "The first real paragraph explains what happened in considerable detail today.\n\
             A second paragraph adds context, with a link and more words here."
        );
    }

    #[test]
    fn short_meta_falls_back_to_paragraphs() {
        let s = plain_summary(&extract(PAGE)).unwrap();
        assert!(s.starts_with("The first real paragraph"), "{s}");
        assert!(!s.contains('\n'));
    }

    #[test]
    fn long_meta_wins() {
        let html = r#"<meta name="description" content="This description is long enough to be a useful summary."><p>x</p>"#;
        assert_eq!(
            plain_summary(&extract(html)).unwrap(),
            "This description is long enough to be a useful summary."
        );
    }

    #[test]
    fn falls_back_to_all_paragraphs_without_article() {
        let html =
            "<body><div><p>Only a plain paragraph outside article tags, but long enough.</p></div></body>";
        assert_eq!(
            plain_summary(&extract(html)).unwrap(),
            "Only a plain paragraph outside article tags, but long enough."
        );
    }

    #[test]
    fn nothing_readable_is_none() {
        assert_eq!(plain_summary(&extract("<html><body><img src=x></body></html>")), None);
    }

    #[test]
    fn truncates_on_sentence_or_word() {
        let s = "One sentence here. Two sentence here that goes on and on.";
        assert_eq!(truncate(s, 30), "One sentence here.");
        assert_eq!(truncate("alpha beta gamma delta", 12), "alpha beta…");
        assert_eq!(truncate("short", 12), "short");
    }

    #[test]
    fn ask_hn_text_is_stripped() {
        assert_eq!(html_to_text("Hi <i>there</i><p>second &amp; para"), "Hi there second & para");
    }
}
