//! New podcast episodes and YouTube videos, from podcast RSS feeds and YouTube's public
//! per-channel feeds (`https://www.youtube.com/feeds/videos.xml?channel_id=…`, no API key).

use super::hackernews::truncate;
use super::rss::ago;
use super::{Ctx, Field, FieldKind, Output, Widget, fit, get_int, get_str, problem, text};
use crate::i18n::{self, tf};
use crate::llm::Llm;
use crate::slot::{Size, Slot, Width};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Duration as Age, Utc};
use scraper::Html;
use std::time::Duration;

const FEED_TIMEOUT: Duration = Duration::from_secs(15);
const SUMMARY_CHARS: usize = 220;
const YOUTUBE_FEED: &str = "https://www.youtube.com/feeds/videos.xml?channel_id=";

pub struct Podcasts;

#[async_trait]
impl Widget for Podcasts {
    fn id(&self) -> &'static str {
        "podcasts"
    }
    fn name(&self) -> &'static str {
        "Podcasts & YouTube"
    }
    fn slot(&self) -> Slot {
        Slot::new(Size::Third, Width::Full)
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Listen & watch"),
            Field::new(
                "feeds",
                "Podcast feed URLs and YouTube channel ids (UC…), separated by spaces",
                FieldKind::Text,
                // NASA's YouTube channel and NPR's Planet Money podcast.
                "UCLA_DiR1FfKNvjuUpBHmylQ https://feeds.npr.org/510289/podcast.xml",
            ),
            Field::new("max_age", "Only items from the last N hours", FieldKind::Number, 24),
            Field::new("count", "Maximum number of items", FieldKind::Number, 6),
        ]
    }

    fn setup(&self, s: &toml::Table) -> Option<String> {
        problem(feed_urls(get_str(s, "feeds")))
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let urls = feed_urls(get_str(s, "feeds"))?;
        let hours = get_int(s, "max_age").clamp(1, 24 * 30);
        let count = get_int(s, "count").clamp(1, 30) as usize;
        let results = futures::future::join_all(urls.iter().map(|u| load(ctx.http, u))).await;
        let mut items = vec![];
        let mut errors = vec![];
        for (url, res) in urls.iter().zip(results) {
            match res {
                Ok(mut f) => items.append(&mut f),
                Err(e) => {
                    eprintln!("podcasts: {url}: {e:#}");
                    errors.push(format!("{url}: {e:#}"));
                }
            }
        }
        if items.is_empty() && !errors.is_empty() {
            bail!("{}", errors.join("; "));
        }
        let mut items = select(items, Utc::now(), Age::hours(hours), count);
        if items.is_empty() {
            bail!("nothing new in the last {hours} hours");
        }
        // Only summarize what the section can show; the rest is counted in "…and N more".
        let (total, cols) = (items.len(), ctx.room.columns(3));
        items.truncate(ctx.room.items(6, cols));
        futures::future::join_all(items.iter_mut().map(|i| summarize(i, ctx.llm, ctx.lang))).await;
        Ok(render(&items, &errors, total, cols, Utc::now(), ctx.lang))
    }
}

/// Feed URLs from the settings field. Bare YouTube channel ids become their feed URL.
pub fn feed_urls(raw: &str) -> Result<Vec<String>> {
    let urls: Vec<String> = raw
        .split_whitespace()
        .flat_map(|w| w.split(','))
        .filter(|u| !u.is_empty())
        .map(|u| {
            if is_channel_id(u) {
                return Ok(format!("{YOUTUBE_FEED}{u}"));
            }
            match reqwest::Url::parse(u) {
                Ok(p) if matches!(p.scheme(), "http" | "https") => Ok(u.to_string()),
                _ => bail!("{u:?} is neither a feed URL (http/https) nor a YouTube channel id (UC…)"),
            }
        })
        .collect::<Result<_>>()?;
    if urls.is_empty() {
        bail!("add at least one podcast feed or YouTube channel id");
    }
    Ok(urls)
}

/// YouTube channel ids are "UC" plus 22 URL-safe base64 characters.
fn is_channel_id(s: &str) -> bool {
    s.len() == 24
        && s.starts_with("UC")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

async fn load(http: &reqwest::Client, url: &str) -> Result<Vec<Item>> {
    let res = http.get(url).timeout(FEED_TIMEOUT).send().await?.error_for_status()?;
    let body = tokio::time::timeout(FEED_TIMEOUT, res.bytes()).await.context("timed out")??;
    parse(&body)
}

#[derive(Debug, PartialEq)]
pub struct Item {
    /// Podcast or channel name.
    pub show: String,
    pub title: String,
    pub when: Option<DateTime<Utc>>,
    pub duration: Option<Duration>,
    /// Cleaned description (plain text, untruncated); replaced by the summary.
    pub summary: Option<String>,
}

/// Parse a podcast RSS feed or a YouTube channel Atom feed (see `tests/fixtures/podcast-*.xml`).
pub fn parse(body: &[u8]) -> Result<Vec<Item>> {
    let f = feed_rs::parser::parse(body).context("not a valid podcast or YouTube feed")?;
    let show = f.title.map(|t| clean(&t.content)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Feed".into());
    Ok(f.entries
        .into_iter()
        .filter_map(|e| {
            let title = e.title.map(|t| clean(&t.content)).filter(|t| !t.is_empty())?;
            let duration = e.media.iter().find_map(|m| m.duration).filter(|d| !d.is_zero());
            // Podcasts: <description>/<content:encoded>; YouTube: <media:description>.
            let summary = e
                .summary
                .map(|t| t.content)
                .or_else(|| e.content.and_then(|c| c.body))
                .or_else(|| e.media.into_iter().find_map(|m| m.description.map(|d| d.content)))
                .map(|d| description(&d))
                .filter(|s| !s.is_empty());
            Some(Item { show: show.clone(), title, when: e.published.or(e.updated), duration, summary })
        })
        .collect())
}

/// Plain text of an HTML or plain description, without links (YouTube descriptions are
/// mostly "subscribe at https://…" lines after the first paragraph).
fn description(s: &str) -> String {
    let t = Html::parse_fragment(s).root_element().text().collect::<Vec<_>>().join(" ");
    let mut words: Vec<&str> =
        t.split_whitespace().filter(|w| !w.contains("://") && !w.starts_with("www.")).collect();
    // "Subscribe:" left dangling by a removed link.
    while words.last().is_some_and(|w| w.ends_with(':')) {
        words.pop();
    }
    words.join(" ")
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Items published within `max_age` (undated ones can't be "new"), newest first, at most `count`.
pub fn select(mut items: Vec<Item>, now: DateTime<Utc>, max_age: Age, count: usize) -> Vec<Item> {
    items.retain(|i| i.when.is_some_and(|w| now - w <= max_age));
    items.sort_by_key(|i| std::cmp::Reverse(i.when));
    items.truncate(count);
    items
}

/// 1-2 sentence summary: from the LLM when configured and the description is long enough,
/// else the cleaned description, truncated.
async fn summarize(item: &mut Item, llm: Option<&dyn Llm>, lang: &str) {
    let Some(desc) = item.summary.take() else { return };
    if let Some(llm) = llm.filter(|_| desc.len() >= 300) {
        let prompt = format!(
            "Show: {}\nEpisode: {}\n\nDescription:\n{}",
            item.show,
            item.title,
            desc.chars().take(4000).collect::<String>()
        );
        match llm
            .complete(
                &format!(
                    "You write for a printed newspaper. In 1-2 plain sentences, say what this podcast \
                     episode or video is about. No preamble, no markdown, no links.{}",
                    i18n::write_in(lang)
                ),
                &prompt,
                200,
            )
            .await
        {
            Ok(s) => {
                item.summary = Some(s.trim().to_string());
                return;
            }
            Err(err) => eprintln!("podcasts: LLM summary failed for {:?}: {err:#}", item.title),
        }
    }
    item.summary = Some(truncate(&desc, SUMMARY_CHARS));
}

pub fn fmt_duration(d: Duration) -> String {
    let mins = d.as_secs().div_ceil(60);
    match mins {
        0..60 => format!("{mins} min"),
        _ => format!("{} h {:02} min", mins / 60, mins % 60),
    }
}

/// `errors` (feeds that failed while others loaded) become small notes after the items.
fn render(
    items: &[Item],
    errors: &[String],
    total: usize,
    cols: usize,
    now: DateTime<Utc>,
    lang: &str,
) -> Output {
    let mut blocks: Vec<String> = items
        .iter()
        .map(|i| {
            let meta: Vec<String> =
                i.duration.map(fmt_duration).into_iter().chain(i.when.map(|w| ago(now, w, lang))).collect();
            let summary = i
                .summary
                .as_deref()
                .map_or(String::new(), |s| format!("parbreak(); text(size: 8.5pt, {}); ", text(s)));
            format!(
                "block({{ set par(spacing: 0.3em, justify: false); \
                 kicker({}); h(0.4em); text(size: 7pt, fill: muted, {}); parbreak(); \
                 text(size: 10pt, weight: \"bold\", hyphenate: false, {}); {summary}}})",
                text(&i.show),
                text(&meta.join(" · ")),
                text(&i.title)
            )
        })
        .collect();
    blocks.extend(
        errors.iter().map(|e| {
            format!("text(size: 7pt, fill: muted, {})", text(&tf(lang, "Could not load: {}", &[e])))
        }),
    );
    let typst = fit(&blocks, cols, total + errors.len());
    let digest = items
        .iter()
        .map(|i| match &i.summary {
            Some(s) => format!("- {}: {} — {s}", i.show, i.title),
            None => format!("- {}: {}", i.show, i.title),
        })
        .collect::<Vec<_>>()
        .join("\n");
    Output { typst, digest }
}

#[cfg(test)]
pub(crate) fn oversized(room: &crate::slot::Room) -> String {
    let items: Vec<Item> = (0..100)
        .map(|i| Item {
            show: format!("Show {i}"),
            title: super::long(30),
            when: Some(Utc::now()),
            duration: Some(Duration::from_secs(3600)),
            summary: Some(super::long(90)),
        })
        .collect();
    let errors: Vec<String> = (0..20).map(|_| super::long(30)).collect();
    render(&items, &errors, 500, room.columns(3), Utc::now(), "en").typst
}

#[cfg(test)]
mod tests {
    use super::*;

    const PODCAST: &[u8] = include_bytes!("../../tests/fixtures/podcast-rss.xml");
    const YOUTUBE: &[u8] = include_bytes!("../../tests/fixtures/podcast-youtube.xml");

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().into()
    }

    #[test]
    fn parses_podcast_with_duration_and_clean_description() {
        let items = parse(PODCAST).unwrap();
        assert_eq!(items.len(), 3);
        let i = &items[0];
        assert_eq!(i.show, "The Example Hour");
        assert_eq!(i.title, "Why bridges sing in the wind");
        assert_eq!(i.when, Some(at("2026-12-19T05:00:00Z")));
        assert_eq!(i.duration, Some(Duration::from_secs(42 * 60 + 10)));
        assert_eq!(
            i.summary.as_deref(),
            Some("An engineer explains why long bridges hum & how they are tuned. Show notes at")
        );
        // HH:MM:SS durations.
        assert_eq!(items[1].duration, Some(Duration::from_secs(3600 + 5 * 60)));
        assert_eq!(items[2].duration, None);
    }

    #[test]
    fn parses_youtube_channel_feed() {
        let items = parse(YOUTUBE).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].show, "Sample Science Channel");
        assert_eq!(items[0].title, "Building a cloud chamber at home");
        assert_eq!(items[0].when, Some(at("2026-12-18T18:30:00Z")));
        assert_eq!(items[0].duration, None);
        assert_eq!(
            items[0].summary.as_deref(),
            Some("We build a cloud chamber from a fish tank and dry ice, and watch cosmic rays.")
        );
    }

    #[test]
    fn rejects_non_feeds() {
        assert!(parse(b"<html><body>nope</body></html>").is_err());
    }

    #[test]
    fn selects_recent_newest_first() {
        let now = at("2026-12-19T12:00:00Z");
        let all = || parse(PODCAST).unwrap().into_iter().chain(parse(YOUTUBE).unwrap()).collect::<Vec<_>>();
        let titles = |v: Vec<Item>| v.into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(
            titles(select(all(), now, Age::hours(24), 10)),
            ["Why bridges sing in the wind", "Building a cloud chamber at home"]
        );
        assert_eq!(titles(select(all(), now, Age::hours(24), 1)), ["Why bridges sing in the wind"]);
        assert_eq!(select(all(), now, Age::hours(72), 10).len(), 5);
        assert!(select(all(), now, Age::hours(1), 10).is_empty());
    }

    #[test]
    fn validates_feeds_and_expands_channel_ids() {
        assert_eq!(
            feed_urls(" UCAAAAAAAAAAAAAAAAAAAA-_ https://pod.example/rss,http://b.example/x").unwrap(),
            [
                "https://www.youtube.com/feeds/videos.xml?channel_id=UCAAAAAAAAAAAAAAAAAAAA-_",
                "https://pod.example/rss",
                "http://b.example/x"
            ]
        );
        assert!(feed_urls("  ").unwrap_err().to_string().contains("at least one"));
        assert!(feed_urls("UCshort").is_err());
        assert!(feed_urls("ftp://pod.example/rss").is_err());
    }

    #[tokio::test]
    async fn summary_without_llm_is_truncated_description() {
        let long = "word ".repeat(100);
        let mut i =
            Item { show: "S".into(), title: "T".into(), when: None, duration: None, summary: Some(long) };
        summarize(&mut i, None, "en").await;
        let s = i.summary.unwrap();
        assert!(s.ends_with('…') && s.chars().count() <= SUMMARY_CHARS + 1, "{s}");

        let llm = crate::widgets::tests::RecordingLlm::default();
        let mut i = Item {
            show: "S".into(),
            title: "T".into(),
            when: None,
            duration: None,
            summary: Some("w ".repeat(200)),
        };
        summarize(&mut i, Some(&llm), "es").await;
        assert_eq!(i.summary.as_deref(), Some("summary"));
        assert!(llm.systems()[0].ends_with("Write in Spanish."), "{:?}", llm.systems());
    }

    #[test]
    fn formats_durations() {
        assert_eq!(fmt_duration(Duration::from_secs(42 * 60 + 10)), "43 min");
        assert_eq!(fmt_duration(Duration::from_secs(3600 + 5 * 60)), "1 h 05 min");
    }

    #[test]
    fn renders_and_escapes() {
        let now = at("2026-12-19T12:00:00Z");
        let items = select(parse(PODCAST).unwrap(), now, Age::hours(24), 5);
        let out = render(&items, &["https://x.example/rss: 404".into()], items.len(), 3, now, "en");
        assert!(out.typst.contains("kicker(\"The Example Hour\")"), "{}", out.typst);
        assert!(out.typst.contains("\"43 min · 7 h ago\""), "{}", out.typst);
        assert!(out.typst.contains("\"Could not load: https://x.example/rss: 404\""));
        assert!(out.digest.starts_with("- The Example Hour: Why bridges sing in the wind"));
    }

    #[test]
    fn renders_in_spanish() {
        let now = at("2026-12-19T12:00:00Z");
        let items = select(parse(PODCAST).unwrap(), now, Age::hours(24), 5);
        let out = render(&items, &["https://x.example/rss: 404".into()], items.len(), 3, now, "es");
        assert!(out.typst.contains("\"43 min · hace 7 h\""), "{}", out.typst);
        assert!(out.typst.contains("\"No se pudo cargar: https://x.example/rss: 404\""));
        assert_eq!(ago(now, at("2026-12-01T12:00:00Z"), "es"), "1 dic");
        assert_eq!(ago(now, at("2026-12-01T12:00:00Z"), "en"), "Dec 1");
    }
}
