use super::hackernews::{balance, truncate};
use super::{Ctx, Field, FieldKind, Output, Widget, get_int, get_str, text};
use crate::i18n::{self, tf};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use chrono::{DateTime, Duration as Age, Utc};
use scraper::{Html, Node};
use std::time::Duration;

const FEED_TIMEOUT: Duration = Duration::from_secs(15);
const SUMMARY_CHARS: usize = 220;

pub struct Rss;

#[async_trait]
impl Widget for Rss {
    fn id(&self) -> &'static str {
        "rss"
    }
    fn name(&self) -> &'static str {
        "RSS / Atom headlines"
    }
    fn fields(&self) -> Vec<Field> {
        vec![
            Field::new("title", "Section title", FieldKind::Text, "Headlines"),
            Field::new(
                "feeds",
                "Feed URLs (separated by spaces)",
                FieldKind::Text,
                "https://feeds.bbci.co.uk/news/world/rss.xml",
            ),
            Field::new("count", "Number of items", FieldKind::Number, 5),
            Field::new("count_mode", "Count items", FieldKind::Select(&["per feed", "in total"]), "per feed"),
            Field::new("max_age", "Max age in hours (0 = any)", FieldKind::Number, 48),
            Field::new("summaries", "Show summaries", FieldKind::Bool, true),
        ]
    }

    async fn fetch(&self, s: &toml::Table, ctx: &Ctx<'_>) -> Result<Output> {
        let urls = feed_urls(get_str(s, "feeds"))?;
        let count = get_int(s, "count").clamp(1, 50) as usize;
        let max_age = match get_int(s, "max_age") {
            h if h > 0 => Some(Age::hours(h)),
            _ => None,
        };
        let summaries = s.get("summaries").and_then(|v| v.as_bool()).unwrap_or(true);
        let results = futures::future::join_all(urls.iter().map(|u| load(ctx.http, u))).await;
        let mut feeds = vec![];
        let mut errors = vec![];
        for (url, res) in urls.iter().zip(results) {
            match res {
                Ok(f) => feeds.push(f),
                Err(e) => {
                    eprintln!("rss: {url}: {e:#}");
                    errors.push(format!("{url}: {e:#}"));
                }
            }
        }
        if feeds.is_empty() {
            bail!("{}", errors.join("; "));
        }
        let feeds = select(feeds, Utc::now(), max_age, count, get_str(s, "count_mode") == "in total");
        if feeds.is_empty() {
            bail!("no items newer than {} hours", get_int(s, "max_age"));
        }
        Ok(render(&feeds, summaries, &errors, ctx.lang))
    }
}

/// Feed URLs from the settings field: separated by whitespace (or commas), http(s) only.
pub fn feed_urls(raw: &str) -> Result<Vec<String>> {
    let urls: Vec<String> = raw
        .split_whitespace()
        .flat_map(|w| w.split(','))
        .filter(|u| !u.is_empty())
        .map(|u| match reqwest::Url::parse(u) {
            Ok(p) if matches!(p.scheme(), "http" | "https") => Ok(u.to_string()),
            _ => bail!("invalid feed URL {u:?} (must start with http:// or https://)"),
        })
        .collect::<Result<_>>()?;
    if urls.is_empty() {
        bail!("add at least one feed URL");
    }
    Ok(urls)
}

async fn load(http: &reqwest::Client, url: &str) -> Result<Feed> {
    let res = http.get(url).timeout(FEED_TIMEOUT).send().await?.error_for_status()?;
    let body = tokio::time::timeout(FEED_TIMEOUT, res.bytes()).await.context("timed out")??;
    parse(&body)
}

#[derive(Debug, PartialEq)]
pub struct Feed {
    pub title: String,
    pub items: Vec<Item>,
}

#[derive(Debug, PartialEq)]
pub struct Item {
    pub title: String,
    pub when: Option<DateTime<Utc>>,
    pub summary: Option<String>,
}

/// Parse an RSS, Atom or JSON feed (see `tests/fixtures/feed-*.xml`), newest items first.
pub fn parse(body: &[u8]) -> Result<Feed> {
    let f = feed_rs::parser::parse(body).context("not a valid RSS/Atom feed")?;
    let mut items: Vec<Item> = f
        .entries
        .into_iter()
        .filter_map(|e| {
            let summary = e
                .summary
                .map(|t| t.content)
                .or_else(|| e.content.and_then(|c| c.body))
                .map(|h| html_to_text(&h))
                .filter(|s| !s.is_empty())
                .map(|s| truncate(&s, SUMMARY_CHARS));
            let title = e.title.map(|t| plain(&t)).filter(|t| !t.is_empty())?;
            Some(Item { title, when: e.published.or(e.updated), summary })
        })
        .collect();
    // Undated items keep their feed order, after the dated ones.
    items.sort_by_key(|i| std::cmp::Reverse(i.when));
    let title = f.title.map(|t| plain(&t)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Feed".into());
    Ok(Feed { title, items })
}

/// Text of an HTML fragment: inline tags (`<b>`, `<a>`…) join their text, other tags
/// (`<p>`, `<br>`, `<li>`…) separate it with a space.
fn html_to_text(html: &str) -> String {
    const INLINE: &[&str] = &[
        "a", "abbr", "b", "cite", "code", "em", "i", "mark", "q", "s", "small", "span", "strong", "sub",
        "sup", "u",
    ];
    let is_block = |n: &Node| n.as_element().is_some_and(|e| !INLINE.contains(&e.name()));
    let mut out = String::new();
    for node in Html::parse_fragment(html).root_element().descendants() {
        // A space where a block starts, and where text follows a block that ended.
        if is_block(node.value()) || node.prev_sibling().is_some_and(|p| is_block(p.value())) {
            out.push(' ');
        }
        if let Node::Text(t) = node.value() {
            out.push_str(t);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Titles are usually plain text; only strip markup when the feed says it is HTML.
fn plain(t: &feed_rs::model::Text) -> String {
    if t.content_type.subty().as_str() == "html" {
        html_to_text(&t.content)
    } else {
        t.content.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// Drop items older than `max_age` (undated items are kept), then keep `count` items per feed
/// or the newest `count` overall. Feeds left empty are dropped; feed order is kept.
pub fn select(
    mut feeds: Vec<Feed>,
    now: DateTime<Utc>,
    max_age: Option<Age>,
    count: usize,
    total: bool,
) -> Vec<Feed> {
    for f in &mut feeds {
        f.items.retain(|i| match (max_age, i.when) {
            (Some(age), Some(when)) => now - when <= age,
            _ => true,
        });
        f.items.truncate(count);
    }
    if total {
        // Rank every remaining item by date (ties: feed order) and keep the first `count`.
        let mut all: Vec<_> = feeds
            .iter()
            .enumerate()
            .flat_map(|(fi, f)| f.items.iter().enumerate().map(move |(ii, i)| (i.when, fi, ii)))
            .collect();
        all.sort_by_key(|&(when, fi, ii)| (std::cmp::Reverse(when), fi, ii));
        all.truncate(count);
        for (fi, f) in feeds.iter_mut().enumerate() {
            let mut ii = 0..;
            f.items.retain(|_| {
                let ii = ii.next().unwrap_or_default();
                all.iter().any(|&(_, a, b)| (a, b) == (fi, ii))
            });
        }
    }
    feeds.retain(|f| !f.items.is_empty());
    feeds
}

/// "12 min ago", "7 h ago", then the date. Also used by the podcasts widget.
pub(super) fn ago(now: DateTime<Utc>, when: DateTime<Utc>, lang: &str) -> String {
    let mins = (now - when).num_minutes().max(0);
    match mins {
        0..60 => tf(lang, "{} min ago", &[&mins]),
        60..2880 => tf(lang, "{} h ago", &[&(mins / 60)]),
        _ => i18n::date(lang, when.naive_utc(), "%b %-d"),
    }
}

fn item(f: &Feed, i: usize, header: bool, summaries: bool, now: DateTime<Utc>, lang: &str) -> String {
    let it = &f.items[i];
    // Inside the item's unbreakable block, so a header never ends a column alone.
    let header = if header { format!("kicker({}); linebreak(); ", text(&f.title)) } else { String::new() };
    let meta = it.when.map_or(String::new(), |w| {
        format!("h(0.4em); text(size: 7pt, fill: muted, {}); ", text(&ago(now, w, lang)))
    });
    let summary = match &it.summary {
        Some(s) if summaries => format!("parbreak(); text(size: 8.5pt, {}); ", text(s)),
        _ => String::new(),
    };
    format!(
        "#block(breakable: false, below: 0.9em, {{ set par(spacing: 0.3em, justify: false); \
         {header}text(size: 10pt, weight: \"bold\", hyphenate: false, {}); {meta}{summary}}})\n",
        text(&it.title)
    )
}

/// `errors` (feeds that failed while others loaded) become a small note under the headlines.
fn render(feeds: &[Feed], summaries: bool, errors: &[String], lang: &str) -> Output {
    let now = Utc::now();
    let items: Vec<(usize, (&Feed, usize))> = feeds
        .iter()
        .flat_map(|f| f.items.iter().enumerate().map(move |(i, it)| (f, i, it)))
        .map(|(f, i, it)| {
            let summary = if summaries { it.summary.as_ref().map_or(0, String::len) } else { 0 };
            (it.title.len() * 2 + summary + 40, (f, i))
        })
        .collect();
    let columns: Vec<String> = balance(items, 3)
        .into_iter()
        .map(|col| {
            let blocks: Vec<String> = col
                .iter()
                .enumerate()
                // A feed's header goes above its first item and atop a column that continues it.
                .map(|(row, &(f, i))| item(f, i, i == 0 || row == 0, summaries, now, lang))
                .collect();
            format!("[{}]", blocks.concat())
        })
        .collect();
    let mut typst = format!("#grid(columns: (1fr, 1fr, 1fr), column-gutter: 1.2em, {})", columns.join(", "));
    for e in errors {
        typst.push_str(&format!(
            "\n#text(size: 7pt, fill: muted, {})",
            text(&tf(lang, "Could not load: {}", &[e]))
        ));
    }
    let digest = feeds
        .iter()
        .map(|f| {
            let items: Vec<String> = f.items.iter().map(|i| format!("- {}", i.title)).collect();
            format!("{}:\n{}", f.title, items.join("\n"))
        })
        .collect::<Vec<_>>()
        .join("\n");
    Output { typst, digest }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &[u8] = include_bytes!("../../tests/fixtures/feed-rss.xml");
    const ATOM: &[u8] = include_bytes!("../../tests/fixtures/feed-atom.xml");

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().into()
    }

    #[test]
    fn parses_rss_newest_first_with_clean_summaries() {
        let f = parse(RSS).unwrap();
        assert_eq!(f.title, "Example Gazette");
        let titles: Vec<&str> = f.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Town council approves new park",
                "Library extends opening hours",
                "Bakery wins regional prize",
                "Undated notice"
            ]
        );
        assert_eq!(f.items[0].when, Some(at("2026-12-19T08:00:00Z")));
        assert_eq!(f.items[0].summary.as_deref(), Some("The park will open next spring & include a pond."));
        assert_eq!(f.items[3].when, None);
        // Long summaries are cut, here at the end of the first sentence.
        assert_eq!(
            f.items[1].summary.as_deref(),
            Some(
                "Starting in January, the library in Exampleville will stay open until nine in the evening \
                 on weekdays, the board announced on Friday after a long public consultation."
            )
        );
    }

    #[test]
    fn parses_atom() {
        let f = parse(ATOM).unwrap();
        assert_eq!(f.title, "Sample Tech Blog");
        assert_eq!(f.items.len(), 2);
        assert_eq!(f.items[0].title, "Vec<T> tips & tricks");
        assert_eq!(f.items[0].when, Some(at("2026-12-18T20:00:00Z")));
        assert_eq!(f.items[0].summary.as_deref(), Some("Three ways to grow a vector."));
    }

    #[test]
    fn html_summaries_keep_word_boundaries() {
        assert_eq!(html_to_text("a <b>pond</b>.<p>Next</p>line<br>x &amp; y"), "a pond. Next line x & y");
    }

    #[test]
    fn rejects_non_feeds() {
        assert!(parse(b"<html><body>nope</body></html>").is_err());
    }

    #[test]
    fn selects_by_age_and_count() {
        let now = at("2026-12-19T12:00:00Z");
        let feeds = || vec![parse(RSS).unwrap(), parse(ATOM).unwrap()];
        // 24h: drops the 3-day-old bakery item, keeps the undated one.
        let per = select(feeds(), now, Some(Age::hours(24)), 10, false);
        assert_eq!(per[0].items.len(), 3);
        assert_eq!(per[1].items.len(), 2);
        // Per feed: 1 each.
        let per = select(feeds(), now, None, 1, false);
        assert_eq!(per.iter().map(|f| f.items.len()).collect::<Vec<_>>(), [1, 1]);
        // In total: the 3 newest across feeds, grouped by feed in feed order.
        let tot = select(feeds(), now, None, 3, true);
        let titles: Vec<&str> = tot.iter().flat_map(|f| f.items.iter().map(|i| i.title.as_str())).collect();
        assert_eq!(
            titles,
            ["Town council approves new park", "Library extends opening hours", "Vec<T> tips & tricks"]
        );
        // Everything too old: nothing left.
        assert!(select(vec![parse(ATOM).unwrap()], now, Some(Age::hours(1)), 5, false).is_empty());
    }

    #[test]
    fn validates_feed_urls() {
        assert_eq!(
            feed_urls(" https://a.example/rss  http://b.example/atom,https://c.example/x ").unwrap(),
            ["https://a.example/rss", "http://b.example/atom", "https://c.example/x"]
        );
        assert!(feed_urls("  ").unwrap_err().to_string().contains("at least one"));
        assert!(feed_urls("ftp://a.example/rss").is_err());
        assert!(feed_urls("not a url").is_err());
    }

    #[test]
    fn renders_feed_headers_and_escapes() {
        let out = render(&[parse(ATOM).unwrap()], true, &["https://x.example/rss: 404".into()], "en");
        assert!(out.typst.contains("\"Could not load: https://x.example/rss: 404\""));
        assert!(out.typst.contains("kicker(\"Sample Tech Blog\")"), "{}", out.typst);
        assert!(out.typst.contains("Three ways"));
        assert!(out.digest.starts_with("Sample Tech Blog:\n- Vec<T> tips & tricks"));
        assert!(!render(&[parse(ATOM).unwrap()], false, &[], "en").typst.contains("Three ways"));
    }
}
